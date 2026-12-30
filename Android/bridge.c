#include <jni.h>
#include <stdlib.h>
#include <string.h>
#include "../Core/iptv.h"

// Java JNI strings use modified UTF-8. Pass UTF-8 bytes to preserve non-BMP names.
static char *copy_bytes(JNIEnv *env, jbyteArray bytes) {
    jsize size = (*env)->GetArrayLength(env, bytes);
    char *text = calloc((size_t)size + 1, 1);
    if (text) (*env)->GetByteArrayRegion(env, bytes, 0, size, (jbyte *)text);
    return text;
}

JNIEXPORT jlong JNICALL Java_local_beck_iptv_Core_open(JNIEnv *env, jclass cls, jbyteArray path,
        jbyteArray language, jboolean show_adult, jboolean allow_resume) {
    char *file = copy_bytes(env, path);
    char *tag = language ? copy_bytes(env, language) : NULL;
    IPTVCore *core = file && (!language || tag) ? iptv_open_display(file, tag, show_adult, allow_resume) : NULL;
    free(tag);
    free(file);
    return (jlong)(intptr_t)core;
}

// Rust calls back synchronously on the importing thread. Local references and
// the stack frame belong only to this invocation, even across Activity recreation.
typedef struct {
    JNIEnv *env;
    jobject allowed;
    jmethodID check;
} GuideTask;

static bool guide_is_cancelled(void *context) {
    GuideTask *task = context;
    JNIEnv *env = task->env;
    return !(*env)->CallBooleanMethod(env, task->allowed, task->check);
}

JNIEXPORT jboolean JNICALL Java_local_beck_iptv_Core_canRefresh(JNIEnv *env, jclass cls,
        jboolean active, jboolean busy, jboolean browsing) {
    return iptv_can_refresh(active, busy, browsing);
}

JNIEXPORT jlong JNICALL Java_local_beck_iptv_Core_guideDeadline(JNIEnv *env, jclass cls, jint trigger, jlong now) {
    return iptv_guide_deadline(trigger, now);
}

static jbyteArray reply_bytes(JNIEnv *env, char *result) {
    if (!result) return NULL;
    jsize size = (jsize)strlen(result);
    jbyteArray bytes = (*env)->NewByteArray(env, size);
    if (bytes) (*env)->SetByteArrayRegion(env, bytes, 0, size, (const jbyte *)result);
    iptv_free_reply(result);
    return bytes;
}

JNIEXPORT jbyteArray JNICALL Java_local_beck_iptv_Core_tick(JNIEnv *env, jclass cls,
        jlong handle, jlong attempt, jlong now) {
    return reply_bytes(env, iptv_media_tick((IPTVCore *)(intptr_t)handle, (uint64_t)attempt, (uint64_t)now));
}

JNIEXPORT jbyteArray JNICALL Java_local_beck_iptv_Core_call(JNIEnv *env, jclass cls, jlong handle,
                                                           jbyteArray input, jbyteArray guidePath, jobject allowed) {
    char *request = copy_bytes(env, input);
    if (!request || (!guidePath && !handle)) { free(request); return NULL; }
    char *result;
    if (guidePath) {
        char *path = copy_bytes(env, guidePath);
        jclass type = allowed ? (*env)->GetObjectClass(env, allowed) : NULL;
        GuideTask task = {env, allowed, type ? (*env)->GetMethodID(env, type, "getAsBoolean", "()Z") : NULL};
        result = path && task.check ? iptv_import_guide(path, request, &task, guide_is_cancelled) : NULL;
        if ((*env)->ExceptionCheck(env)) {
            if (result) iptv_free_reply(result);
            result = NULL;
        }
        free(path);
    } else {
        result = iptv_request((IPTVCore *)(intptr_t)handle, request);
    }
    free(request);
    return reply_bytes(env, result);
}

JNIEXPORT void JNICALL Java_local_beck_iptv_Core_dispose(JNIEnv *env, jclass cls, jlong handle) {
    if (handle) iptv_close((IPTVCore *)(intptr_t)handle);
}
