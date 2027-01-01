#include "include/TVEFormatHelpers.h"
#include <AudioToolbox/AudioToolbox.h>
#include <stddef.h>

static int tve_avcc_parameter_sets(
    const uint8_t *data,
    int size,
    const uint8_t **sets,
    size_t *sizes,
    int capacity
) {
    if (data == NULL || size < 7 || data[0] != 1 || capacity < 2) return 0;
    int offset = 5;
    int count = 0;
    int sps_count = data[offset++] & 0x1f;
    for (int i = 0; i < sps_count && count < capacity; i++) {
        if (offset + 2 > size) return 0;
        int length = ((int)data[offset] << 8) | (int)data[offset + 1];
        offset += 2;
        if (length <= 0 || offset + length > size) return 0;
        sets[count] = data + offset;
        sizes[count++] = (size_t)length;
        offset += length;
    }
    if (offset >= size) return 0;
    int pps_count = data[offset++];
    for (int i = 0; i < pps_count && count < capacity; i++) {
        if (offset + 2 > size) return 0;
        int length = ((int)data[offset] << 8) | (int)data[offset + 1];
        offset += 2;
        if (length <= 0 || offset + length > size) return 0;
        sets[count] = data + offset;
        sizes[count++] = (size_t)length;
        offset += length;
    }
    return count;
}

CMFormatDescriptionRef tve_owned_copy_avc_format(const uint8_t *avcc, int32_t size) {
    if (!avcc || size < 7 || avcc[0] != 1) return NULL;
    const uint8_t *sets[32] = {0};
    size_t sizes[32] = {0};
    int count = tve_avcc_parameter_sets(avcc, size, sets, sizes, 32);
    if (count < 2) return NULL;
    int length_size = (avcc[4] & 3) + 1;
    if (length_size == 3) return NULL;
    CMFormatDescriptionRef description = NULL;
    OSStatus result = CMVideoFormatDescriptionCreateFromH264ParameterSets(
        kCFAllocatorDefault, (size_t)count, sets, sizes, length_size, &description);
    return result == noErr ? description : NULL;
}

static int tve_hvcc_parameter_sets(
    const uint8_t *data,
    int size,
    const uint8_t **sets,
    size_t *sizes,
    int capacity
) {
    if (data == NULL || size < 23 || data[0] != 1 || capacity < 3) return 0;
    int offset = 23;
    int arrays = data[22];
    int count = 0;
    for (int i = 0; i < arrays; i++) {
        if (offset + 3 > size) return 0;
        int nal_type = data[offset] & 0x3f;
        int num_nalus = ((int)data[offset + 1] << 8) | (int)data[offset + 2];
        offset += 3;
        for (int j = 0; j < num_nalus; j++) {
            if (offset + 2 > size) return 0;
            int length = ((int)data[offset] << 8) | (int)data[offset + 1];
            offset += 2;
            if (length <= 0 || offset + length > size) return 0;
            if ((nal_type == 32 || nal_type == 33 || nal_type == 34) && count < capacity) {
                sets[count] = data + offset;
                sizes[count++] = (size_t)length;
            }
            offset += length;
        }
    }
    return count;
}

CMFormatDescriptionRef tve_owned_copy_hevc_format(const uint8_t *hvcc, int32_t size) {
    if (!hvcc || size < 23 || hvcc[0] != 1) return NULL;
    const uint8_t *sets[32] = {0};
    size_t sizes[32] = {0};
    int count = tve_hvcc_parameter_sets(hvcc, size, sets, sizes, 32);
    if (count < 3) return NULL;
    int length_size = (hvcc[21] & 3) + 1;
    if (length_size == 3) return NULL;
    CMFormatDescriptionRef description = NULL;
    OSStatus result = CMVideoFormatDescriptionCreateFromHEVCParameterSets(
        kCFAllocatorDefault, (size_t)count, sets, sizes, length_size, NULL, &description);
    return result == noErr ? description : NULL;
}

static CMFormatDescriptionRef tve_owned_copy_atom_video_format(
    CMVideoCodecType codec,
    CFStringRef atom_name,
    const uint8_t *config,
    int32_t size,
    int32_t width,
    int32_t height
) {
    if (!config || size <= 0 || width <= 0 || height <= 0) return NULL;
    CFDataRef data = CFDataCreate(kCFAllocatorDefault, config, size);
    if (!data) return NULL;
    const void *atom_keys[1] = { atom_name };
    const void *atom_vals[1] = { data };
    CFDictionaryRef atoms = CFDictionaryCreate(
        kCFAllocatorDefault, atom_keys, atom_vals, 1,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
    );
    CFRelease(data);
    if (!atoms) return NULL;
    const void *ext_keys[1] = { kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms };
    const void *ext_vals[1] = { atoms };
    CFDictionaryRef ext = CFDictionaryCreate(
        kCFAllocatorDefault, ext_keys, ext_vals, 1,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
    );
    CFRelease(atoms);
    if (!ext) return NULL;
    CMVideoFormatDescriptionRef description = NULL;
    OSStatus result = CMVideoFormatDescriptionCreate(
        kCFAllocatorDefault, codec, width, height, ext, &description
    );
    CFRelease(ext);
    return result == noErr ? description : NULL;
}

CMFormatDescriptionRef tve_owned_copy_av1_format(
    const uint8_t *av1c,
    int32_t size,
    int32_t width,
    int32_t height
) {
    return tve_owned_copy_atom_video_format(0x61763031u /* av01 */, CFSTR("av1C"), av1c, size, width, height);
}

CMFormatDescriptionRef tve_owned_copy_vp9_format(
    const uint8_t *vpcc,
    int32_t size,
    int32_t width,
    int32_t height
) {
    return tve_owned_copy_atom_video_format(0x76703039u /* vp09 */, CFSTR("vpcC"), vpcc, size, width, height);
}

CMFormatDescriptionRef tve_owned_copy_mpeg2_format(
    int32_t width,
    int32_t height
) {
    if (width <= 0 || height <= 0) return NULL;
    CMVideoFormatDescriptionRef description = NULL;
    OSStatus result = CMVideoFormatDescriptionCreate(
        kCFAllocatorDefault, kCMVideoCodecType_MPEG2Video, width, height, NULL, &description
    );
    return result == noErr ? description : NULL;
}

// Preserve hvcC and the VUI extensions. Profile 5 has no ordinary HEVC base layer.
CMFormatDescriptionRef tve_owned_copy_dolby_format(
    CMFormatDescriptionRef base, const uint8_t *config, int32_t size
) {
    if (size < 5 || size > 64 || (config[3] & 7) != 5) return NULL;
    const int profile = config[2] >> 1;
    if (profile != 5 && profile != 8) return NULL;
    CFDictionaryRef original = CMFormatDescriptionGetExtensions(base);
    if (!original) return NULL;
    CFStringRef key = kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms;
    CFDictionaryRef atoms = CFDictionaryGetValue(original, key);
    if (!atoms || CFGetTypeID(atoms) != CFDictionaryGetTypeID() ||
        !CFDictionaryContainsKey(atoms, CFSTR("hvcC"))) return NULL;
    CFMutableDictionaryRef ext = CFDictionaryCreateMutableCopy(NULL, 0, original);
    CFMutableDictionaryRef copy = CFDictionaryCreateMutableCopy(NULL, 0, atoms);
    CFDataRef dv = CFDataCreate(NULL, config, size);
    CMVideoFormatDescriptionRef result = NULL;
    if (ext && copy && dv) {
        CFDictionarySetValue(copy, profile == 5 ? CFSTR("dvcC") : CFSTR("dvvC"), dv);
        CFDictionarySetValue(ext, key, copy);
        CMVideoDimensions dims = CMVideoFormatDescriptionGetDimensions(base);
        CMVideoCodecType codec = profile == 5 ? 0x64766831u /* dvh1 */ : kCMVideoCodecType_HEVC;
        if (CMVideoFormatDescriptionCreate(NULL, codec, dims.width, dims.height, ext, &result) != noErr) {
            if (result) CFRelease(result);
            result = NULL;
        }
    }
    if (dv) CFRelease(dv);
    if (copy) CFRelease(copy);
    if (ext) CFRelease(ext);
    return result;
}

static AudioChannelLayoutTag tve_audio_channel_layout_tag(int32_t channels, bool is_ac3) {
    switch (channels) {
        case 1: return kAudioChannelLayoutTag_Mono;
        case 2: return kAudioChannelLayoutTag_Stereo;
        case 3: return kAudioChannelLayoutTag_AAC_3_0;
        case 4: return kAudioChannelLayoutTag_AAC_4_0;
        case 5: return kAudioChannelLayoutTag_AAC_5_0;
        case 6: return is_ac3 ? kAudioChannelLayoutTag_MPEG_5_1_D : kAudioChannelLayoutTag_AAC_5_1;
        case 8: return kAudioChannelLayoutTag_AAC_7_1;
        default: return 0;
    }
}

CMFormatDescriptionRef tve_owned_copy_aac_format(
    const uint8_t *asc,
    int32_t size,
    int32_t sample_rate,
    int32_t channels
) {
    if (!asc || size < 2 || sample_rate <= 0 || channels < 1 || channels > 8) return NULL;
    const unsigned aot = asc[0] >> 3;
    AudioStreamBasicDescription asbd = {0};
    asbd.mSampleRate = sample_rate;
    if (aot == 29) {
        asbd.mFormatID = kAudioFormatMPEG4AAC_HE_V2;
        asbd.mFramesPerPacket = 2048;
    } else if (aot == 5) {
        asbd.mFormatID = kAudioFormatMPEG4AAC_HE;
        asbd.mFramesPerPacket = 2048;
    } else {
        asbd.mFormatID = kAudioFormatMPEG4AAC;
        asbd.mFramesPerPacket = 1024;
    }
    asbd.mChannelsPerFrame = channels;
    CMFormatDescriptionRef description = NULL;
    // Let Core Audio negotiate the actual output route, including 5.1 -> stereo downmix.
    AudioChannelLayoutTag tag = tve_audio_channel_layout_tag(channels, false);
    if (tag != 0) {
        AudioChannelLayout layout = {0};
        layout.mChannelLayoutTag = tag;
        OSStatus status = CMAudioFormatDescriptionCreate(kCFAllocatorDefault, &asbd,
            offsetof(AudioChannelLayout, mChannelDescriptions), &layout,
            (size_t)size, asc, NULL, &description);
        if (status == noErr && description) return description;
        if (description) CFRelease(description);
        description = NULL;
    }
    OSStatus result = CMAudioFormatDescriptionCreate(
        kCFAllocatorDefault, &asbd, 0, NULL, (size_t)size, asc, NULL, &description);
    return result == noErr ? description : NULL;
}

CMFormatDescriptionRef tve_owned_copy_mp2_format(int32_t sample_rate, int32_t channels) {
    if (sample_rate <= 0 || channels < 1 || channels > 2) return NULL;
    AudioStreamBasicDescription asbd = {0};
    asbd.mSampleRate = sample_rate;
    asbd.mFormatID = kAudioFormatMPEGLayer2;
    asbd.mFramesPerPacket = 1152;
    asbd.mChannelsPerFrame = channels;
    CMFormatDescriptionRef description = NULL;
    OSStatus result = CMAudioFormatDescriptionCreate(
        kCFAllocatorDefault, &asbd, 0, NULL, 0, NULL, NULL, &description);
    return result == noErr ? description : NULL;
}

CMFormatDescriptionRef tve_owned_copy_mp3_format(int32_t sample_rate, int32_t channels) {
    if (sample_rate <= 0 || channels < 1 || channels > 2) return NULL;
    AudioStreamBasicDescription asbd = {0};
    asbd.mSampleRate = sample_rate;
    asbd.mFormatID = kAudioFormatMPEGLayer3;
    asbd.mFramesPerPacket = 1152;
    asbd.mChannelsPerFrame = channels;
    CMFormatDescriptionRef description = NULL;
    OSStatus result = CMAudioFormatDescriptionCreate(
        kCFAllocatorDefault, &asbd, 0, NULL, 0, NULL, NULL, &description);
    return result == noErr ? description : NULL;
}

CMFormatDescriptionRef tve_owned_copy_opus_format(int32_t sample_rate, int32_t channels) {
    if (channels < 1 || channels > 8) return NULL;
    AudioStreamBasicDescription asbd = {0};
    asbd.mSampleRate = sample_rate > 0 ? sample_rate : 48000;
    asbd.mFormatID = kAudioFormatOpus;
    asbd.mFramesPerPacket = 960;
    asbd.mChannelsPerFrame = channels;
    CMFormatDescriptionRef description = NULL;
    AudioChannelLayoutTag tag = tve_audio_channel_layout_tag(channels, false);
    if (tag != 0) {
        AudioChannelLayout layout = {0};
        layout.mChannelLayoutTag = tag;
        OSStatus status = CMAudioFormatDescriptionCreate(
            kCFAllocatorDefault, &asbd,
            offsetof(AudioChannelLayout, mChannelDescriptions), &layout,
            0, NULL, NULL, &description);
        if (status == noErr && description) return description;
        if (description) CFRelease(description);
        description = NULL;
    }
    OSStatus result = CMAudioFormatDescriptionCreate(
        kCFAllocatorDefault, &asbd, 0, NULL, 0, NULL, NULL, &description);
    return result == noErr ? description : NULL;
}

CMFormatDescriptionRef tve_owned_copy_ac3_format(int32_t sample_rate, int32_t channels) {
    if (sample_rate <= 0 || channels < 1 || channels > 8) return NULL;
    AudioStreamBasicDescription asbd = {0};
    asbd.mSampleRate = sample_rate;
    asbd.mFormatID = kAudioFormatAC3;
    asbd.mFramesPerPacket = 1536;
    asbd.mChannelsPerFrame = channels;
    CMFormatDescriptionRef description = NULL;
    AudioChannelLayoutTag tag = tve_audio_channel_layout_tag(channels, true);
    if (tag != 0) {
        AudioChannelLayout layout = {0};
        layout.mChannelLayoutTag = tag;
        OSStatus status = CMAudioFormatDescriptionCreate(
            kCFAllocatorDefault, &asbd,
            offsetof(AudioChannelLayout, mChannelDescriptions), &layout,
            0, NULL, NULL, &description);
        if (status == noErr && description) return description;
        if (description) CFRelease(description);
        description = NULL;
    }
    OSStatus result = CMAudioFormatDescriptionCreate(
        kCFAllocatorDefault, &asbd, 0, NULL, 0, NULL, NULL, &description);
    return result == noErr ? description : NULL;
}

CMFormatDescriptionRef tve_owned_copy_eac3_format(int32_t sample_rate, int32_t channels) {
    if (sample_rate <= 0 || channels < 1 || channels > 8) return NULL;
    AudioStreamBasicDescription asbd = {0};
    asbd.mSampleRate = sample_rate;
    asbd.mFormatID = kAudioFormatEnhancedAC3;
    asbd.mFramesPerPacket = 1536;
    asbd.mChannelsPerFrame = channels;
    CMFormatDescriptionRef description = NULL;
    AudioChannelLayoutTag tag = tve_audio_channel_layout_tag(channels, true);
    if (tag != 0) {
        AudioChannelLayout layout = {0};
        layout.mChannelLayoutTag = tag;
        OSStatus status = CMAudioFormatDescriptionCreate(
            kCFAllocatorDefault, &asbd,
            offsetof(AudioChannelLayout, mChannelDescriptions), &layout,
            0, NULL, NULL, &description);
        if (status == noErr && description) return description;
        if (description) CFRelease(description);
        description = NULL;
    }
    OSStatus result = CMAudioFormatDescriptionCreate(
        kCFAllocatorDefault, &asbd, 0, NULL, 0, NULL, NULL, &description);
    return result == noErr ? description : NULL;
}

CMFormatDescriptionRef tve_owned_copy_flac_format(
    const uint8_t *config,
    int32_t size,
    int32_t sample_rate,
    int32_t channels
) {
    if (sample_rate <= 0 || channels < 1 || channels > 8) return NULL;
    const uint8_t *si = NULL;
    if (config && size >= 42 && config[0] == 'f' && config[1] == 'L' && config[2] == 'a' && config[3] == 'C') {
        si = config + 8;
    } else if (config && size >= 38 && (config[0] & 0x7f) == 0) {
        si = config + 4;
    } else if (config && size == 34) {
        si = config;
    }
    if (!si) return NULL;

    uint16_t min_bs = ((uint16_t)si[0] << 8) | si[1];
    uint16_t max_bs = ((uint16_t)si[2] << 8) | si[3];
    uint32_t bits = (((uint32_t)(si[12] & 1) << 4) | (si[13] >> 4)) + 1;

    // CoreAudio expects ISO BMFF dfLa box payload as magicCookie:
    // 4-byte version/flags (0) + 4-byte METADATA_BLOCK_HEADER (last=1, type=0, len=34) + 34-byte STREAMINFO.
    uint8_t dfla[42];
    dfla[0] = 0; dfla[1] = 0; dfla[2] = 0; dfla[3] = 0;
    dfla[4] = 0x80; dfla[5] = 0x00; dfla[6] = 0x00; dfla[7] = 0x22;
    memcpy(dfla + 8, si, 34);

    AudioStreamBasicDescription asbd = {0};
    asbd.mSampleRate = sample_rate;
    asbd.mFormatID = kAudioFormatFLAC;
    asbd.mFormatFlags = (bits == 24) ? kAppleLosslessFormatFlag_24BitSourceData
                      : (bits == 32) ? kAppleLosslessFormatFlag_32BitSourceData
                      : (bits == 20) ? kAppleLosslessFormatFlag_20BitSourceData
                                     : kAppleLosslessFormatFlag_16BitSourceData;
    asbd.mFramesPerPacket = (min_bs > 0 && min_bs == max_bs) ? max_bs : 0;
    asbd.mChannelsPerFrame = channels;

    CMFormatDescriptionRef description = NULL;
    AudioChannelLayoutTag tag = tve_audio_channel_layout_tag(channels, false);
    if (tag != 0) {
        AudioChannelLayout layout = {0};
        layout.mChannelLayoutTag = tag;
        OSStatus status = CMAudioFormatDescriptionCreate(
            kCFAllocatorDefault, &asbd,
            offsetof(AudioChannelLayout, mChannelDescriptions), &layout,
            sizeof(dfla), dfla, NULL, &description);
        if (status == noErr && description) return description;
        if (description) CFRelease(description);
        description = NULL;
    }
    OSStatus result = CMAudioFormatDescriptionCreate(
        kCFAllocatorDefault, &asbd, 0, NULL, sizeof(dfla), dfla, NULL, &description);
    return result == noErr ? description : NULL;
}

CMFormatDescriptionRef tve_owned_copy_pcm_format(
    const uint8_t *config,
    int32_t size,
    int32_t sample_rate,
    int32_t channels
) {
    if (sample_rate <= 0 || channels < 1 || channels > 8) return NULL;
    uint32_t bits = 16;
    bool big_endian = false;
    bool is_float = false;
    bool is_signed = true;
    if (config && size >= 4) {
        bits = config[0];
        big_endian = config[1] != 0;
        is_float = config[2] != 0;
        is_signed = config[3] != 0;
    }
    if (bits != 8 && bits != 16 && bits != 24 && bits != 32 && bits != 64) return NULL;

    AudioStreamBasicDescription asbd = {0};
    asbd.mSampleRate = sample_rate;
    asbd.mFormatID = kAudioFormatLinearPCM;
    asbd.mFormatFlags = kAudioFormatFlagIsPacked
        | (big_endian ? kAudioFormatFlagIsBigEndian : 0)
        | (is_float ? kAudioFormatFlagIsFloat : (is_signed ? kAudioFormatFlagIsSignedInteger : 0));
    asbd.mBitsPerChannel = bits;
    asbd.mChannelsPerFrame = (UInt32)channels;
    asbd.mFramesPerPacket = 1;
    asbd.mBytesPerFrame = (bits / 8) * (UInt32)channels;
    asbd.mBytesPerPacket = asbd.mBytesPerFrame;

    CMFormatDescriptionRef description = NULL;
    AudioChannelLayoutTag tag = tve_audio_channel_layout_tag(channels, false);
    if (tag != 0) {
        AudioChannelLayout layout = {0};
        layout.mChannelLayoutTag = tag;
        OSStatus status = CMAudioFormatDescriptionCreate(
            kCFAllocatorDefault, &asbd,
            offsetof(AudioChannelLayout, mChannelDescriptions), &layout,
            0, NULL, NULL, &description);
        if (status == noErr && description) return description;
        if (description) CFRelease(description);
        description = NULL;
    }
    OSStatus result = CMAudioFormatDescriptionCreate(
        kCFAllocatorDefault, &asbd, 0, NULL, 0, NULL, NULL, &description);
    return result == noErr ? description : NULL;
}

CMFormatDescriptionRef tve_owned_copy_video_format_with_color(
    CMFormatDescriptionRef base_format,
    uint16_t primaries,
    uint16_t transfer,
    uint16_t matrix,
    bool full_range,
    const uint8_t *mdcv,
    int32_t mdcv_size,
    const uint8_t *clli,
    int32_t clli_size
) {
    if (!base_format) return NULL;
    CFDictionaryRef existing = CMFormatDescriptionGetExtensions(base_format);
    CFMutableDictionaryRef ext = existing
        ? CFDictionaryCreateMutableCopy(kCFAllocatorDefault, 0, existing)
        : CFDictionaryCreateMutable(kCFAllocatorDefault, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    if (!ext) return NULL;

    if (primaries == 9) {
        CFDictionarySetValue(ext, kCMFormatDescriptionExtension_ColorPrimaries, kCMFormatDescriptionColorPrimaries_ITU_R_2020);
    } else if (primaries == 1) {
        CFDictionarySetValue(ext, kCMFormatDescriptionExtension_ColorPrimaries, kCMFormatDescriptionColorPrimaries_ITU_R_709_2);
    }

    if (primaries == 5 || primaries == 6) {
        CFDictionarySetValue(ext, kCMFormatDescriptionExtension_ColorPrimaries,
            primaries == 5 ? kCMFormatDescriptionColorPrimaries_EBU_3213 : kCMFormatDescriptionColorPrimaries_SMPTE_C);
    }
    if (transfer == 16) {
        CFDictionarySetValue(ext, kCMFormatDescriptionExtension_TransferFunction, kCMFormatDescriptionTransferFunction_SMPTE_ST_2084_PQ);
    } else if (transfer == 18) {
        CFDictionarySetValue(ext, kCMFormatDescriptionExtension_TransferFunction, kCMFormatDescriptionTransferFunction_ITU_R_2100_HLG);
    } else if (transfer == 1 || transfer == 6 || transfer == 14 || transfer == 15) {
        CFDictionarySetValue(ext, kCMFormatDescriptionExtension_TransferFunction, kCMFormatDescriptionTransferFunction_ITU_R_709_2);
    }

    if (matrix == 9) {
        CFDictionarySetValue(ext, kCMFormatDescriptionExtension_YCbCrMatrix, kCMFormatDescriptionYCbCrMatrix_ITU_R_2020);
    } else if (matrix == 5 || matrix == 6) {
        CFDictionarySetValue(ext, kCMFormatDescriptionExtension_YCbCrMatrix, kCMFormatDescriptionYCbCrMatrix_ITU_R_601_4);
    } else if (matrix == 1) {
        CFDictionarySetValue(ext, kCMFormatDescriptionExtension_YCbCrMatrix, kCMFormatDescriptionYCbCrMatrix_ITU_R_709_2);
    }

    CFDictionarySetValue(ext, kCMFormatDescriptionExtension_FullRangeVideo, full_range ? kCFBooleanTrue : kCFBooleanFalse);

    if (mdcv != NULL && mdcv_size == 24) {
        CFDataRef data = CFDataCreate(kCFAllocatorDefault, mdcv, mdcv_size);
        if (data) {
            CFDictionarySetValue(ext, kCMFormatDescriptionExtension_MasteringDisplayColorVolume, data);
            CFRelease(data);
        }
    }
    if (clli != NULL && clli_size == 4) {
        CFDataRef data = CFDataCreate(kCFAllocatorDefault, clli, clli_size);
        if (data) {
            CFDictionarySetValue(ext, kCMFormatDescriptionExtension_ContentLightLevelInfo, data);
            CFRelease(data);
        }
    }

    CMVideoDimensions dims = CMVideoFormatDescriptionGetDimensions(base_format);
    CMVideoCodecType codec = CMFormatDescriptionGetMediaSubType(base_format);
    CMVideoFormatDescriptionRef out = NULL;
    OSStatus status = CMVideoFormatDescriptionCreate(
        kCFAllocatorDefault, codec, dims.width, dims.height, ext, &out);
    CFRelease(ext);
    return status == noErr ? out : NULL;
}
