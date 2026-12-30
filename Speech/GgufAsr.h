#pragma once
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

typedef struct TVGgufAsr TVGgufAsr;

// Returns 1 when libmtmd audio support is compiled in, 0 otherwise.
int tv_gguf_asr_available(void);

// Opens a GGUF LLM + audio mmproj pair. Returns NULL if unavailable or failed.
TVGgufAsr *tv_gguf_asr_open(const char *model_path, const char *mmproj_path, int n_threads);

// Transcribes mono 16 kHz float PCM. Returned UTF-8 pointer stays valid until
// the next call or tv_gguf_asr_close. Returns NULL on failure or cancellation.
const char *tv_gguf_asr_transcribe(TVGgufAsr *s, const float *pcm16k, int n_samples,
                                   const char *language_hint, int timeout_ms);

void tv_gguf_asr_cancel(TVGgufAsr *s);
void tv_gguf_asr_close(TVGgufAsr *s);

#ifdef __cplusplus
}
#endif
