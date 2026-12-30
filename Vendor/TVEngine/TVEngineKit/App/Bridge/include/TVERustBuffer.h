#ifndef TVE_RUST_BUFFER_H
#define TVE_RUST_BUFFER_H
#include <stdint.h>
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
/* NUL-terminated snapshot of the active HLS subtitle group. Contains private URLs. */
int32_t tve_rust_subtitle_source(uint32_t abi, uint64_t scope, uint8_t *out, uint64_t capacity);
/* NUL-terminated snapshot of the active HLS audio group and selected URL. */
int32_t tve_rust_audio_tracks(uint32_t abi, uint64_t scope, uint8_t *out, uint64_t capacity);
int32_t tve_rust_select_audio_track(uint32_t abi, uint64_t scope, uint32_t index);
/* Tokens are generation-checked identities, never foreign object addresses. */
typedef struct {
    uint32_t abi_major;
    uint32_t struct_size;
    uint64_t lease;
    const uint8_t *data;
    uint64_t length;
} TVERustView;
typedef struct {
    uint64_t source_hi, source_lo, source_generation;
    uint64_t request_hi, request_lo, host_generation;
    uint64_t clock_domain_hi, clock_domain_lo;
} TVERustScopeKey;
int32_t tve_rust_media_block_admit(uint32_t abi, uint64_t scope,
    const TVERustScopeKey *key, uint32_t key_size, uint64_t token,
    uint64_t lease, uint32_t charged_bytes, uint64_t now_ns);
int32_t tve_rust_media_block_finish(uint32_t abi, uint64_t scope,
    const TVERustScopeKey *key, uint32_t key_size, uint64_t token,
    uint64_t lease, uint32_t charged_bytes, int32_t return_status);
/* A private, mutable 4096-byte cache page. stable_seconds=0 imports hints only. */
// Nine fields: media sequence, discontinuity, PTS, DTS, timescale, origin, source time ticks/scale/epoch.
int32_t tve_rust_frame_source(uint32_t abi, uint64_t scope, uint64_t token, int64_t *out, uint64_t length) __attribute__((weak_import));
static inline int32_t tve_rust_optional_frame_source(uint32_t abi, uint64_t scope, uint64_t token,
    int64_t *out, uint64_t length) {
    if (tve_rust_frame_source == NULL) return 2;
    return tve_rust_frame_source(abi, scope, token, out, length);
}
int32_t tve_rust_discard_decoded_video(uint32_t abi, uint64_t scope, uint64_t token) __attribute__((weak_import));
static inline int32_t tve_rust_optional_discard_decoded_video(uint32_t abi, uint64_t scope, uint64_t token) {
    if (tve_rust_discard_decoded_video == NULL) return 2;
    return tve_rust_discard_decoded_video(abi, scope, token);
}
int32_t tve_rust_playback_history(uint32_t abi, uint64_t scope, uint64_t stable_seconds, uint8_t *page, uint64_t length);
int32_t tve_rust_resource_abi(uint32_t *out);
int32_t tve_rust_clock_now_ns(uint64_t *out);
int32_t tve_rust_buffer_create(uint32_t abi, uint64_t scope, uint64_t capacity, uint64_t now_ns, uint64_t *out);
int32_t tve_rust_buffer_append(uint32_t abi, uint64_t buffer, const uint8_t *src, uint64_t length, uint64_t now_ns);
/* Inspect after 4608 bytes. 0 = ordinary body, 1 = TS, 2 = FLV, 3 = MKV, 4 = ISO-BMFF, 5 = ElementaryAudio. */
int32_t tve_rust_buffer_live_hint(uint32_t abi, uint64_t buffer, uint64_t *out);
/* Zero requests the complete segment. */
// End-of-input track mask: bit 0 video, bit 1 audio.
int32_t tve_rust_final_drain(uint32_t abi, uint64_t scope, uint64_t *out);
// 0 queries the checkpoint. 1 and 2 confirm task completion and body release
// for the first and second attempt. 1 returns a final check or zero.
int32_t tve_rust_ts_retry(uint32_t abi, uint64_t scope, uint64_t request, uint32_t action, uint64_t *out);
int32_t tve_rust_abr_deadline(uint32_t abi, uint64_t scope, uint64_t request, uint64_t *out);
int32_t tve_rust_slow_video_recovery_rate(uint32_t abi, uint64_t scope, uint64_t request, uint64_t *out);
int32_t tve_rust_set_retry_start_rate(uint32_t abi, uint64_t scope, uint64_t rate);
// 1 reports network failure, HTTP codes report server errors.
int32_t tve_rust_abr_probe(uint32_t abi, uint64_t scope, uint64_t request, uint32_t action);
int32_t tve_rust_note_cached_ts_tail(uint32_t abi, uint64_t scope, uint64_t total);
int32_t tve_rust_translation_preroll(uint32_t abi, uint64_t scope, uint64_t deadline_ns);
int32_t tve_rust_cached_ts_tail_deadline(uint32_t abi, uint64_t scope, uint64_t request, uint64_t *out);
int32_t tve_rust_split_startup_plan(uint32_t abi, uint64_t scope, uint64_t request, uint8_t *out, uint64_t capacity);
int32_t tve_rust_startup_ts_url(uint32_t abi, uint64_t scope, uint64_t request, uint8_t *out, uint64_t capacity);
int32_t tve_rust_ts_prefix_bytes(uint32_t abi, uint64_t scope, uint64_t request, uint64_t total, uint64_t *out);
int32_t tve_rust_buffer_seal(uint32_t abi, uint64_t buffer, uint64_t expected_length, uint64_t now_ns);
int32_t tve_rust_buffer_lease(uint32_t abi, uint64_t buffer, uint64_t offset, uint64_t length, uint64_t now_ns, uint64_t *out);
int32_t tve_rust_buffer_release(uint32_t abi, uint64_t buffer);
int32_t tve_rust_lease_clone(uint32_t abi, uint64_t lease, uint64_t now_ns, uint64_t *out);
int32_t tve_rust_lease_view(uint32_t abi, uint64_t lease, TVERustView *inout_view);
int32_t tve_rust_lease_release(uint32_t abi, uint64_t lease);
/* kind 1: actual FreeBlock callback; kind 2: creation/preparation failure cleanup. */
int32_t tve_rust_host_lease_return(uint32_t abi, uint64_t lease, uint32_t kind);
int32_t tve_rust_local_index(uint32_t abi, uint64_t scope, uint64_t request, int32_t fd, uint64_t target_ms, uint64_t *offset);
int32_t tve_rust_local_seekable(uint32_t abi, uint64_t scope, uint64_t *anchor_ms);
int32_t tve_rust_media_duration_ms(uint32_t abi, uint64_t scope, uint64_t *out_ms);
int32_t tve_rust_media_seek_ms(uint32_t abi, uint64_t scope, uint64_t target_ms, uint64_t *out_byte_offset);
#ifdef __cplusplus
}
static_assert(sizeof(TVERustScopeKey) == 64, "TVERustScopeKey size");
static_assert(sizeof(TVERustView) == 32, "TVERustView size");
static_assert(offsetof(TVERustView, data) == 16, "TVERustView pointer offset");
#else
_Static_assert(sizeof(TVERustScopeKey) == 64, "TVERustScopeKey size");
_Static_assert(sizeof(TVERustView) == 32, "TVERustView size");
_Static_assert(offsetof(TVERustView, data) == 16, "TVERustView pointer offset");
#endif
#endif
