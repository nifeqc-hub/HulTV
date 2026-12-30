#include <jni.h>
#include <limits.h>
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <android/native_window_jni.h>
#include <android/log.h>

#include <libavcodec/avcodec.h>
#include <libavutil/avutil.h>
#include <libavutil/channel_layout.h>
#include <libavutil/imgutils.h>
#include <libavutil/opt.h>
#include <libswresample/swresample.h>
#include <libswscale/swscale.h>

#define LOGE(...) __android_log_print(ANDROID_LOG_ERROR, "TVEFfmpegDec", __VA_ARGS__)

enum {
    CODEC_H264  = 1,
    CODEC_HEVC  = 2,
    CODEC_MPEG2 = 3,
    CODEC_VP9   = 4,
    CODEC_AAC   = 101,
    CODEC_AC3   = 102,
    CODEC_EAC3  = 103,
    CODEC_MP2   = 104,
    CODEC_MP3   = 105,
    CODEC_OPUS  = 106,
};

static enum AVCodecID map_codec_id(jint id) {
    switch (id) {
        case CODEC_H264:  return AV_CODEC_ID_H264;
        case CODEC_HEVC:  return AV_CODEC_ID_HEVC;
        case CODEC_MPEG2: return AV_CODEC_ID_MPEG2VIDEO;
        case CODEC_VP9:   return AV_CODEC_ID_VP9;
        case CODEC_AAC:   return AV_CODEC_ID_AAC;
        case CODEC_AC3:   return AV_CODEC_ID_AC3;
        case CODEC_EAC3:  return AV_CODEC_ID_EAC3;
        case CODEC_MP2:   return AV_CODEC_ID_MP2;
        case CODEC_MP3:   return AV_CODEC_ID_MP3;
        case CODEC_OPUS:  return AV_CODEC_ID_OPUS;
        default:          return AV_CODEC_ID_NONE;
    }
}

typedef struct {
    AVCodecContext *ctx;
    AVPacket *pkt;
    AVFrame *frame;
    SwrContext *swr;
    int out_sr;
    int out_ch;
    enum AVSampleFormat swr_in_fmt;
    int swr_in_sr;
    AVChannelLayout swr_in_layout;
    uint8_t *pcm_buf;
    size_t pcm_cap;
} AudioDec;

typedef struct {
    AVCodecContext *ctx;
    AVPacket *pkt;
    AVFrame *frame;
    struct SwsContext *sws;
    int sws_w;
    int sws_h;
    int sws_fmt;
} VideoDec;

static void copy_extradata(JNIEnv *env, AVCodecContext *ctx, jbyteArray extradata) {
    if (!extradata) return;
    jsize len = (*env)->GetArrayLength(env, extradata);
    if (len <= 0) return;
    uint8_t *buf = (uint8_t *)av_mallocz((size_t)len + AV_INPUT_BUFFER_PADDING_SIZE);
    if (!buf) return;
    (*env)->GetByteArrayRegion(env, extradata, 0, len, (jbyte *)buf);
    ctx->extradata = buf;
    ctx->extradata_size = (int)len;
}

JNIEXPORT jlong JNICALL
Java_tve_engine_android_TVEFfmpegDecoder_nativeOpenAudio(
        JNIEnv *env, jclass cls, jint codecId, jint sampleRate, jint channels, jbyteArray extradata) {
    (void)cls;
    enum AVCodecID cid = map_codec_id(codecId);
    const AVCodec *codec = avcodec_find_decoder(cid);
    if (!codec) return 0;

    AudioDec *d = (AudioDec *)calloc(1, sizeof(AudioDec));
    if (!d) return 0;
    d->ctx = avcodec_alloc_context3(codec);
    d->pkt = av_packet_alloc();
    d->frame = av_frame_alloc();
    if (!d->ctx || !d->pkt || !d->frame) {
        if (d->ctx) avcodec_free_context(&d->ctx);
        if (d->pkt) av_packet_free(&d->pkt);
        if (d->frame) av_frame_free(&d->frame);
        free(d);
        return 0;
    }
    d->ctx->sample_rate = sampleRate > 0 ? sampleRate : 48000;
    if (channels > 0 && channels <= 8) {
        av_channel_layout_default(&d->ctx->ch_layout, channels);
    }
    copy_extradata(env, d->ctx, extradata);
    if (avcodec_open2(d->ctx, codec, NULL) < 0) {
        avcodec_free_context(&d->ctx);
        av_packet_free(&d->pkt);
        av_frame_free(&d->frame);
        free(d);
        return 0;
    }
    d->out_sr = d->ctx->sample_rate;
    d->out_ch = channels > 0 ? (channels > 2 ? 2 : channels) : 2;
    d->swr_in_fmt = AV_SAMPLE_FMT_NONE;
    return (jlong)(intptr_t)d;
}

JNIEXPORT jint JNICALL
Java_tve_engine_android_TVEFfmpegDecoder_nativeAudioSampleRate(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    AudioDec *d = (AudioDec *)(intptr_t)handle;
    return d ? d->out_sr : 0;
}

JNIEXPORT jint JNICALL
Java_tve_engine_android_TVEFfmpegDecoder_nativeAudioChannels(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    AudioDec *d = (AudioDec *)(intptr_t)handle;
    return d ? d->out_ch : 0;
}

static int append_audio_frame(AudioDec *d, size_t *total) {
    const AVFrame *frame = d->frame;
    int sample_rate = frame->sample_rate > 0 ? frame->sample_rate : d->ctx->sample_rate;
    if (sample_rate <= 0 || frame->ch_layout.nb_channels <= 0 || frame->ch_layout.nb_channels > 8 ||
        frame->nb_samples <= 0) return AVERROR_INVALIDDATA;
    int channels = frame->ch_layout.nb_channels == 1 ? 1 : 2;
    enum AVSampleFormat format = (enum AVSampleFormat)frame->format;
    if (*total && (sample_rate != d->out_sr || channels != d->out_ch)) return AVERROR_INVALIDDATA;

    if (!d->swr || d->swr_in_fmt != format || d->swr_in_sr != sample_rate ||
        av_channel_layout_compare(&d->swr_in_layout, &frame->ch_layout) != 0) {
        swr_free(&d->swr);
        av_channel_layout_uninit(&d->swr_in_layout);
        int result = av_channel_layout_copy(&d->swr_in_layout, &frame->ch_layout);
        if (result < 0) return result;
        AVChannelLayout output_layout;
        av_channel_layout_default(&output_layout, channels);
        result = swr_alloc_set_opts2(&d->swr, &output_layout, AV_SAMPLE_FMT_S16, sample_rate,
                                    &d->swr_in_layout, format, sample_rate, 0, NULL);
        av_channel_layout_uninit(&output_layout);
        if (result >= 0) result = swr_init(d->swr);
        if (result < 0) {
            swr_free(&d->swr);
            return result;
        }
        d->swr_in_fmt = format;
        d->swr_in_sr = sample_rate;
    }

    const size_t max_pcm_bytes = 2 * 1024 * 1024;
    int samples = swr_get_out_samples(d->swr, frame->nb_samples);
    size_t frame_bytes = (size_t)channels * sizeof(int16_t);
    if (samples <= 0 || (size_t)samples > (max_pcm_bytes - *total) / frame_bytes)
        return AVERROR_INVALIDDATA;
    size_t need = *total + (size_t)samples * frame_bytes;
    if (need > d->pcm_cap) {
        uint8_t *grown = realloc(d->pcm_buf, need);
        if (!grown) return AVERROR(ENOMEM);
        d->pcm_buf = grown;
        d->pcm_cap = need;
    }
    uint8_t *output[] = { d->pcm_buf + *total };
    int converted = swr_convert(d->swr, output, samples,
                               (const uint8_t **)frame->extended_data, frame->nb_samples);
    if (converted < 0) return converted;
    *total += (size_t)converted * frame_bytes;
    d->out_sr = sample_rate;
    d->out_ch = channels;
    return 0;
}

static int decode_audio_packet(AudioDec *d) {
    int result = avcodec_send_packet(d->ctx, d->pkt);
    av_packet_unref(d->pkt);
    // Every successful call drains the decoder until EAGAIN. Treat a rejected
    // input as an error rather than attributing a previous packet's PCM to it.
    if (result < 0) return result;
    size_t total = 0;
    while ((result = avcodec_receive_frame(d->ctx, d->frame)) == 0) {
        result = append_audio_frame(d, &total);
        av_frame_unref(d->frame);
        if (result < 0) return result;
    }
    return result == AVERROR(EAGAIN) || result == AVERROR_EOF ? (int)total : result;
}

static jbyteArray audio_decode_error(JNIEnv *env, int result) {
    jclass error_class = (*env)->FindClass(env, "java/lang/IllegalStateException");
    if (error_class) {
        char message[64];
        snprintf(message, sizeof(message), "FFmpeg audio packet failed (%d)", result);
        (*env)->ThrowNew(env, error_class, message);
    }
    return NULL;
}

JNIEXPORT jbyteArray JNICALL
Java_tve_engine_android_TVEFfmpegDecoder_nativeDecodeAudio(
        JNIEnv *env, jclass cls, jlong handle, jbyteArray packet, jint size) {
    (void)cls;
    AudioDec *d = (AudioDec *)(intptr_t)handle;
    if (!d || !packet || size <= 0 || size > (*env)->GetArrayLength(env, packet))
        return audio_decode_error(env, AVERROR(EINVAL));

    int result = av_new_packet(d->pkt, size);
    if (result < 0) return audio_decode_error(env, result);
    (*env)->GetByteArrayRegion(env, packet, 0, size, (jbyte *)d->pkt->data);
    if ((*env)->ExceptionCheck(env)) {
        av_packet_unref(d->pkt);
        return NULL;
    }

    result = decode_audio_packet(d);
    if (result < 0) return audio_decode_error(env, result);
    if (result == 0) return NULL;
    jbyteArray output = (*env)->NewByteArray(env, (jsize)result);
    if (output) (*env)->SetByteArrayRegion(env, output, 0, (jsize)result, (const jbyte *)d->pcm_buf);
    return output;
}

JNIEXPORT void JNICALL
Java_tve_engine_android_TVEFfmpegDecoder_nativeFlushAudio(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    AudioDec *d = (AudioDec *)(intptr_t)handle;
    if (!d) return;
    avcodec_flush_buffers(d->ctx);
    swr_free(&d->swr);
    av_channel_layout_uninit(&d->swr_in_layout);
}

JNIEXPORT void JNICALL
Java_tve_engine_android_TVEFfmpegDecoder_nativeCloseAudio(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    AudioDec *d = (AudioDec *)(intptr_t)handle;
    if (!d) return;
    swr_free(&d->swr);
    av_channel_layout_uninit(&d->swr_in_layout);
    if (d->frame) av_frame_free(&d->frame);
    if (d->pkt) av_packet_free(&d->pkt);
    if (d->ctx) avcodec_free_context(&d->ctx);
    free(d->pcm_buf);
    free(d);
}

JNIEXPORT jlong JNICALL
Java_tve_engine_android_TVEFfmpegDecoder_nativeOpenVideo(
        JNIEnv *env, jclass cls, jint codecId, jint width, jint height, jbyteArray extradata) {
    (void)cls;
    enum AVCodecID cid = map_codec_id(codecId);
    const AVCodec *codec = avcodec_find_decoder(cid);
    if (!codec) return 0;

    VideoDec *d = (VideoDec *)calloc(1, sizeof(VideoDec));
    if (!d) return 0;
    d->ctx = avcodec_alloc_context3(codec);
    d->pkt = av_packet_alloc();
    d->frame = av_frame_alloc();
    if (!d->ctx || !d->pkt || !d->frame) {
        if (d->ctx) avcodec_free_context(&d->ctx);
        if (d->pkt) av_packet_free(&d->pkt);
        if (d->frame) av_frame_free(&d->frame);
        free(d);
        return 0;
    }
    if (width > 0) d->ctx->width = width;
    if (height > 0) d->ctx->height = height;
    d->ctx->thread_count = 4;
    d->ctx->thread_type = FF_THREAD_SLICE | FF_THREAD_FRAME;
    copy_extradata(env, d->ctx, extradata);
    if (avcodec_open2(d->ctx, codec, NULL) < 0) {
        avcodec_free_context(&d->ctx);
        av_packet_free(&d->pkt);
        av_frame_free(&d->frame);
        free(d);
        return 0;
    }
    return (jlong)(intptr_t)d;
}

JNIEXPORT jint JNICALL
Java_tve_engine_android_TVEFfmpegDecoder_nativeDecodeVideoToSurface(
        JNIEnv *env, jclass cls, jlong handle, jbyteArray packet, jint size, jobject surface) {
    (void)cls;
    VideoDec *d = (VideoDec *)(intptr_t)handle;
    if (!d || !packet || size <= 0 || !surface) return 0;

    if (av_new_packet(d->pkt, size) < 0) return 0;
    (*env)->GetByteArrayRegion(env, packet, 0, size, (jbyte *)d->pkt->data);
    int ret = avcodec_send_packet(d->ctx, d->pkt);
    av_packet_unref(d->pkt);
    if (ret < 0 && ret != AVERROR(EAGAIN)) return 0;

    ANativeWindow *win = ANativeWindow_fromSurface(env, surface);
    if (!win) return 0;

    int rendered = 0;
    while (avcodec_receive_frame(d->ctx, d->frame) == 0) {
        int fw = d->frame->width;
        int fh = d->frame->height;
        int ffmt = d->frame->format;
        if (fw > 0 && fh > 0) {
            if (!d->sws || d->sws_w != fw || d->sws_h != fh || d->sws_fmt != ffmt) {
                if (d->sws) sws_freeContext(d->sws);
                d->sws = sws_getContext(fw, fh, (enum AVPixelFormat)ffmt,
                                        fw, fh, AV_PIX_FMT_RGBA,
                                        SWS_FAST_BILINEAR, NULL, NULL, NULL);
                d->sws_w = fw;
                d->sws_h = fh;
                d->sws_fmt = ffmt;
                ANativeWindow_setBuffersGeometry(win, fw, fh, WINDOW_FORMAT_RGBA_8888);
            }
            ANativeWindow_Buffer buf;
            if (d->sws && ANativeWindow_lock(win, &buf, NULL) == 0) {
                uint8_t *dstData[4] = { (uint8_t *)buf.bits, NULL, NULL, NULL };
                int dstLinesize[4] = { buf.stride * 4, 0, 0, 0 };
                sws_scale(d->sws, (const uint8_t *const *)d->frame->data, d->frame->linesize,
                          0, fh, dstData, dstLinesize);
                ANativeWindow_unlockAndPost(win);
                rendered++;
            }
        }
        av_frame_unref(d->frame);
    }
    ANativeWindow_release(win);
    return rendered;
}

JNIEXPORT void JNICALL
Java_tve_engine_android_TVEFfmpegDecoder_nativeFlushVideo(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    VideoDec *d = (VideoDec *)(intptr_t)handle;
    if (d && d->ctx) avcodec_flush_buffers(d->ctx);
}

JNIEXPORT void JNICALL
Java_tve_engine_android_TVEFfmpegDecoder_nativeCloseVideo(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    VideoDec *d = (VideoDec *)(intptr_t)handle;
    if (!d) return;
    if (d->sws) sws_freeContext(d->sws);
    if (d->frame) av_frame_free(&d->frame);
    if (d->pkt) av_packet_free(&d->pkt);
    if (d->ctx) avcodec_free_context(&d->ctx);
    free(d);
}
