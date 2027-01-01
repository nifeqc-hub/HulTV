#ifndef TVE_FORMAT_HELPERS_H
#define TVE_FORMAT_HELPERS_H

#include <CoreMedia/CoreMedia.h>
#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

CF_RETURNS_RETAINED CMFormatDescriptionRef _Nullable tve_owned_copy_avc_format(
    const uint8_t * _Nullable avcc,
    int32_t size
);

CF_RETURNS_RETAINED CMFormatDescriptionRef _Nullable tve_owned_copy_hevc_format(
    const uint8_t * _Nullable hvcc,
    int32_t size
);

CF_RETURNS_RETAINED CMFormatDescriptionRef _Nullable tve_owned_copy_av1_format(
    const uint8_t * _Nullable av1c,
    int32_t size,
    int32_t width,
    int32_t height
);

CF_RETURNS_RETAINED CMFormatDescriptionRef _Nullable tve_owned_copy_vp9_format(
    const uint8_t * _Nullable vpcc,
    int32_t size,
    int32_t width,
    int32_t height
);
CMFormatDescriptionRef _Nullable tve_owned_copy_mpeg2_format(
    int32_t width,
    int32_t height
);

CF_RETURNS_RETAINED CMFormatDescriptionRef _Nullable tve_owned_copy_dolby_format(
    CMFormatDescriptionRef _Nonnull base, const uint8_t * _Nonnull config, int32_t size
);

CF_RETURNS_RETAINED CMFormatDescriptionRef _Nullable tve_owned_copy_aac_format(
    const uint8_t * _Nullable asc,
    int32_t size,
    int32_t sample_rate,
    int32_t channels
);

CF_RETURNS_RETAINED CMFormatDescriptionRef _Nullable tve_owned_copy_mp2_format(
    int32_t sample_rate,
    int32_t channels
);

CF_RETURNS_RETAINED CMFormatDescriptionRef _Nullable tve_owned_copy_mp3_format(
    int32_t sample_rate,
    int32_t channels
);

CF_RETURNS_RETAINED CMFormatDescriptionRef _Nullable tve_owned_copy_opus_format(
    int32_t sample_rate,
    int32_t channels
);

CF_RETURNS_RETAINED CMFormatDescriptionRef _Nullable tve_owned_copy_ac3_format(
    int32_t sample_rate,
    int32_t channels
);

CF_RETURNS_RETAINED CMFormatDescriptionRef _Nullable tve_owned_copy_eac3_format(
    int32_t sample_rate,
    int32_t channels
);

CF_RETURNS_RETAINED CMFormatDescriptionRef _Nullable tve_owned_copy_flac_format(
    const uint8_t * _Nullable config,
    int32_t size,
    int32_t sample_rate,
    int32_t channels
);

CF_RETURNS_RETAINED CMFormatDescriptionRef _Nullable tve_owned_copy_pcm_format(
    const uint8_t * _Nullable config,
    int32_t size,
    int32_t sample_rate,
    int32_t channels
);

CF_RETURNS_RETAINED CMFormatDescriptionRef _Nullable tve_owned_copy_video_format_with_color(
    CMFormatDescriptionRef _Nonnull base_format,
    uint16_t primaries,
    uint16_t transfer,
    uint16_t matrix,
    bool full_range,
    const uint8_t * _Nullable mdcv,
    int32_t mdcv_size,
    const uint8_t * _Nullable clli,
    int32_t clli_size
);

#ifdef __cplusplus
}
#endif

#endif
