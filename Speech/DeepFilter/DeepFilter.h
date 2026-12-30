#pragma once
#ifdef __cplusplus
extern "C" {
#endif

// The handle has one serial owner. Each frame is 480 mono float samples at
// 48 kHz. Process three extra zero frames and remove the first 1440 samples.
// A failed frame leaves output unchanged and requires a reset before reuse.
void *tv_df_create(void);
void tv_df_destroy(void *handle);
int tv_df_reset(void *handle);
int tv_df_frame(void *handle, const float *input, float *output);

#ifdef __cplusplus
}
#endif
