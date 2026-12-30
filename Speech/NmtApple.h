#pragma once
#ifdef __cplusplus
extern "C" {
#endif
typedef struct TVNmt TVNmt;
TVNmt *tv_nmt_create(const char *model_dir, const char *source_sp, const char *target_sp, int family);
// Returns a newly allocated UTF-8 string; caller frees with tv_nmt_free.
char *tv_nmt_translate(TVNmt *nmt, const char *text, const char *source, const char *target);
void tv_nmt_free(char *text);
void tv_nmt_destroy(TVNmt *nmt);
// Safely extracts sentencepiece.model and model/* from an Argos .argosmodel zip.
// Returns 1 on success, 0 on failure.
int tv_nmt_extract_argos(const char *zip_path, const char *out_dir);
#ifdef __cplusplus
}
#endif
