//! Pure-Rust FLV (Flash Video / HTTP-FLV) demuxer for live IPTV & CDN streams.
//! Legacy and enhanced AVC, HEVC, AAC, MP3, plus AV1, VP9, Opus and Dolby audio.
//! Outputs the exact DemuxedTs / DemuxedTrack format used by ts.rs so both
//! Apple and Android hosts consume FLV without any extra FFI or renderer code.

mod geometry;

use crate::*;
use crate::ts::{DemuxedTrack, DemuxedTs};
use sha2::{Digest, Sha256};

const FLV_TIMESCALE: u32 = 1_000; // FLV timestamps are in milliseconds.

const ADTS_SAMPLE_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

pub(crate) fn is_flv(bytes: &[u8]) -> bool {
    if bytes.len() < 13 || !bytes.starts_with(b"FLV\x01") { return false; }
    let offset = u32::from_be_bytes(bytes[5..9].try_into().unwrap()) as usize;
    offset >= 9 && offset <= bytes.len() - 4 && bytes[offset..offset + 4] == [0; 4]
}

fn parse_asc_info(asc: &[u8]) -> Option<(u32, u32)> {
    if asc.len() < 2 { return None; }
    let sr_idx = (((asc[0] & 0x07) << 1) | ((asc[1] >> 7) & 0x01)) as usize;
    let sr = *ADTS_SAMPLE_RATES.get(sr_idx)?;
    let ch = ((asc[1] >> 3) & 0x0f) as u32;
    if ch == 0 || ch > 7 { return None; }
    Some((sr, if ch == 7 { 8 } else { ch }))
}

fn parse_mp3_sr_ch(frame: &[u8]) -> Option<(u32, u32, i64)> {
    if frame.len() < 4 || frame[0] != 0xff || (frame[1] & 0xe0) != 0xe0 { return None; }
    let ver = (frame[1] >> 3) & 0x03;
    let layer = (frame[1] >> 1) & 0x03;
    let sr_idx = ((frame[2] >> 2) & 0x03) as usize;
    let ch_mode = (frame[3] >> 6) & 0x03;
    if ver == 1 || layer == 0 || layer == 3 || sr_idx == 3 { return None; }
    let sr = match ver {
        3 => [44100u32, 48000, 32000][sr_idx],
        2 => [22050u32, 24000, 16000][sr_idx],
        0 => [11025u32, 12000, 8000][sr_idx],
        _ => return None,
    };
    let ch = if ch_mode == 3 { 1 } else { 2 };
    let spf = if ver == 3 || layer == 2 { 1152i64 } else { 576i64 };
    Some((sr, ch, spf))
}

// Opus frame duration in 48 kHz samples, before FLV millisecond rounding.
fn opus_samples(packet: &[u8]) -> Option<i64> {
    let toc = *packet.first()?;
    let frame = match toc >> 3 {
        0..=11 => [480, 960, 1920, 2880][usize::from(toc >> 3 & 3)],
        12..=15 => if toc & 8 == 0 { 480 } else { 960 },
        _ => 120 << (toc >> 3 & 3),
    };
    let count = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => i64::from(packet.get(1)? & 63),
    };
    let samples = frame * count;
    (1..=5760).contains(&samples).then_some(samples)
}

// Normalize the legacy packet-type byte and enhanced FourCC envelope.
// Only single-track sequence starts and coded frames carry decoder data.
fn audio_tag(body: &[u8]) -> Option<(MediaCodec, bool, &[u8])> {
    let header = *body.first()?;
    let (codec, kind, offset) = match header >> 4 {
        2 | 14 => (MediaCodec::Mp3, 1, 1),
        10 => (MediaCodec::Aac, *body.get(1)?, 2),
        9 => {
            let codec = match body.get(1..5)? {
                b"mp4a" => MediaCodec::Aac,
                b".mp3" => MediaCodec::Mp3,
                b"Opus" => MediaCodec::Opus,
                b"ac-3" => MediaCodec::Ac3,
                b"ec-3" => MediaCodec::Eac3,
                b"fLaC" => MediaCodec::Flac,
                _ => return None,
            };
            (codec, header & 15, 5)
        }
        _ => return None,
    };
    (kind <= 1 && body.len() > offset).then(|| (codec, kind == 0, &body[offset..]))
}

pub(crate) fn demux_flv(bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Result<DemuxedTs, CoreError> {
    demux_window(bytes, cancelled, None)
}

fn demux_window(bytes: &[u8], cancelled: &dyn Fn() -> bool, prior: Option<&FlvTail>) -> Result<DemuxedTs, CoreError> {
    if bytes.len() > 24 * 1024 * 1024 { return Err(CoreError::Budget); }
    if !is_flv(bytes) { return Err(CoreError::Unsupported); }

    let data_offset = u32::from_be_bytes([bytes[5], bytes[6], bytes[7], bytes[8]]) as usize;
    if data_offset < 9 || data_offset + 4 > bytes.len() { return Err(CoreError::Extent); }

    let mut pos = data_offset + 4; // Skip initial PreviousTagSize0 (4 bytes).

    let mut last_dts = prior.and_then(|p| p.last_dts);
    let mut video_codec: Option<MediaCodec> = None;
    let mut video_config: Option<Vec<u8>> = None;
    let mut video_payload = Vec::new();
    let mut video_raw: Vec<(i64, i64, u64, u64, bool)> = Vec::new();

    let mut audio_codec: Option<MediaCodec> = None;
    let mut audio_config: Option<Vec<u8>> = None;
    let mut audio_sr = 0u32;
    let mut audio_ch = 0u32;
    let mut audio_payload = Vec::new();
    let mut audio_raw: Vec<(i64, u64, u64, i64)> = Vec::new();

    while pos + 11 <= bytes.len() {
        if cancelled() { return Err(CoreError::Revoked); }
        let tag_type = bytes[pos]; // Never dispatch filtered/encrypted data as a plain tag.
        let data_size = ((bytes[pos + 1] as usize) << 16)
            | ((bytes[pos + 2] as usize) << 8)
            | (bytes[pos + 3] as usize);
        let ts_lower = ((bytes[pos + 4] as u32) << 16)
            | ((bytes[pos + 5] as u32) << 8)
            | (bytes[pos + 6] as u32);
        let ts_ext = bytes[pos + 7] as u32;
        let raw = (ts_ext << 24) | ts_lower;
        // FLV timestamps are unsigned milliseconds. Cached sequence headers
        // and metadata commonly have timestamp zero and must not move time.
        let dts = if let Some(prev) = last_dts {
            prev.checked_add(i64::from(raw.wrapping_sub(prev as u32) as i32)).ok_or(CoreError::Overflow)?
        } else { i64::from(raw) };

        let body_start = pos + 11;
        let body_end = body_start + data_size;
        if body_end > bytes.len() {
            // Live FLV window cut mid-tag: stop cleanly on complete tags so far.
            break;
        }
        let body = &bytes[body_start..body_end];
        pos = body_end.saturating_add(4); // Advance past PreviousTagSizeN.

        let sample_count = video_raw.len() + audio_raw.len();
        match tag_type {
            9 if !body.is_empty() => {
                // Video tag
                let first = body[0];
                let is_ex = (first & 0x80) != 0;
                if is_ex {
                    // Enhanced RTMP / FLV video.
                    if body.len() < 5 { continue; }
                    let frame_type = (first >> 4) & 0x07;
                    let pkt_type = first & 0x0f;
                    let fourcc = &body[1..5];
                    if !matches!(pkt_type, 0 | 1 | 3) || frame_type == 5 { continue; }
                    let codec = match fourcc {
                        b"hvc1" | b"hev1" => MediaCodec::Hevc,
                        b"avc1" => MediaCodec::H264,
                        b"av01" => MediaCodec::Av1,
                        b"vp09" => MediaCodec::Vp9,
                        _ => continue,
                    };
                    if video_codec.is_some_and(|c| c != codec)
                        && (pkt_type != 0 || body.len() <= 5 || !video_raw.is_empty()) {
                        return Err(CoreError::Unsupported);
                    }
                    video_codec = Some(codec);
                    match pkt_type {
                        0 => {
                            // PacketTypeSequenceStart
                            if body.len() > 5 {
                                if body.len() > 65536 + 5 { return Err(CoreError::Budget); }
                                if !video_raw.is_empty() && video_config.as_deref() != Some(&body[5..]) {
                                    return Err(CoreError::Unsupported);
                                }
                                video_config = Some(body[5..].to_vec());
                            }
                        }
                        1 if matches!(codec, MediaCodec::H264 | MediaCodec::Hevc) => {
                            // PacketTypeCodedFrames -> 3-byte signed CTO + length-prefixed NALUs
                            if body.len() <= 8 { continue; }
                            let cto = sign_extend_24(body[5], body[6], body[7]);
                            let nals = &body[8..];
                            let off = video_payload.len() as u64;
                            video_payload.extend_from_slice(nals);
                            video_raw.push((dts, dts + cto, off, nals.len() as u64, frame_type == 1));
                        }
                        1 | 3 => {
                            // AV1 and VP9 have no AVC composition offset.
                            if body.len() <= 5 { continue; }
                            let nals = &body[5..];
                            let off = video_payload.len() as u64;
                            video_payload.extend_from_slice(nals);
                            video_raw.push((dts, dts, off, nals.len() as u64, frame_type == 1));
                        }
                        _ => {}
                    }
                } else {
                    let frame_type = (first >> 4) & 0x0f;
                    let codec_id = first & 0x0f;
                    let codec = match codec_id {
                        7 => MediaCodec::H264,
                        12 => MediaCodec::Hevc, // Widely used Chinese CDN HEVC-in-FLV extension
                        _ => continue,
                    };
                    if body.len() < 5 { continue; }
                    let pkt_type = body[1];
                    let cto = sign_extend_24(body[2], body[3], body[4]);
                    if video_codec.is_some_and(|c| c != codec)
                        && (pkt_type != 0 || body.len() <= 5 || !video_raw.is_empty()) {
                        return Err(CoreError::Unsupported);
                    }
                    video_codec = Some(codec);
                    match pkt_type {
                        0 => {
                            if body.len() > 5 {
                                if body.len() > 65536 + 5 { return Err(CoreError::Budget); }
                                if !video_raw.is_empty() && video_config.as_deref() != Some(&body[5..]) {
                                    return Err(CoreError::Unsupported);
                                }
                                video_config = Some(body[5..].to_vec());
                            }
                        }
                        1 => {
                            if body.len() <= 5 { continue; }
                            let nals = &body[5..];
                            let off = video_payload.len() as u64;
                            video_payload.extend_from_slice(nals);
                            video_raw.push((dts, dts + cto, off, nals.len() as u64, frame_type == 1));
                        }
                        _ => {}
                    }
                }
            }
            8 if !body.is_empty() => {
                let Some((codec, sequence, raw)) = audio_tag(body) else { continue; };
                if audio_codec.is_some_and(|c| c != codec) {
                    if !audio_raw.is_empty() { return Err(CoreError::Unsupported); }
                    audio_codec = None;
                    audio_config = None;
                    audio_sr = 0;
                    audio_ch = 0;
                }
                if sequence {
                    if raw.len() > 65536 { return Err(CoreError::Budget); }
                    let (rate, channels, normalized_cfg) = match codec {
                        MediaCodec::Aac => {
                            let (r, c) = parse_asc_info(raw).ok_or(CoreError::Unsupported)?;
                            (r, c, raw.to_vec())
                        }
                        MediaCodec::Opus if raw.len() == 19 && raw.starts_with(b"OpusHead")
                            && raw[8] == 1 && matches!(raw[9], 1 | 2) && raw[18] == 0 =>
                            (48000, u32::from(raw[9]), raw.to_vec()),
                        MediaCodec::Opus => return Err(CoreError::Unsupported),
                        MediaCodec::Flac => {
                            let si = if raw.len() >= 42 && raw.starts_with(b"fLaC") {
                                &raw[8..42]
                            } else if raw.len() >= 38 && (raw[0] & 0x7f) == 0 {
                                &raw[4..38]
                            } else if raw.len() == 34 {
                                raw
                            } else {
                                return Err(CoreError::Unsupported);
                            };
                            let sr = (u32::from(si[10]) << 12) | (u32::from(si[11]) << 4) | (u32::from(si[12]) >> 4);
                            let ch = ((u32::from(si[12]) >> 1) & 0x07) + 1;
                            if sr == 0 || !(1..=8).contains(&ch) { return Err(CoreError::Unsupported); }
                            let mut cfg = Vec::with_capacity(42);
                            cfg.extend_from_slice(b"fLaC");
                            cfg.extend_from_slice(&[0x80, 0x00, 0x00, 0x22]);
                            cfg.extend_from_slice(si);
                            (sr, ch, cfg)
                        }
                        _ => continue,
                    };
                    if !audio_raw.is_empty() && audio_config.as_deref() != Some(normalized_cfg.as_slice()) {
                        return Err(CoreError::Unsupported);
                    }
                    audio_codec = Some(codec);
                    audio_sr = rate;
                    audio_ch = channels;
                    audio_config = Some(normalized_cfg);
                    continue;
                }
                let (rate, channels, samples) = match codec {
                    MediaCodec::Aac if audio_sr > 0 => (audio_sr, audio_ch, 1024),
                    MediaCodec::Opus if audio_sr > 0 =>
                        (audio_sr, audio_ch, opus_samples(raw).ok_or(CoreError::Extent)?),
                    MediaCodec::Flac if audio_sr > 0 => (audio_sr, audio_ch, 4096),
                    MediaCodec::Mp3 => {
                        let Some(info) = parse_mp3_sr_ch(raw) else { continue; };
                        info
                    }
                    MediaCodec::Ac3 => {
                        let (sr, ch, len) = crate::ts::parse_ac3_frame_header(raw).ok_or(CoreError::Extent)?;
                        if len != raw.len() || raw[5] >> 3 > 10 { return Err(CoreError::Unsupported); }
                        (sr, ch, 1536)
                    }
                    MediaCodec::Eac3 => {
                        let (sr, ch, len, count) = crate::ts::parse_eac3_frame_header(raw).ok_or(CoreError::Extent)?;
                        if len != raw.len() || raw[2] >> 6 == 1 { return Err(CoreError::Unsupported); }
                        (sr, ch, count)
                    }
                    _ => continue,
                };
                if audio_sr == 0 {
                    audio_codec = Some(codec);
                    audio_sr = rate;
                    audio_ch = channels;
                    let mut config = match codec {
                        MediaCodec::Ac3 => b"ac-3".to_vec(),
                        MediaCodec::Eac3 => b"ec-3".to_vec(),
                        _ => b"mp3 ".to_vec(),
                    };
                    if codec != MediaCodec::Mp3 {
                        config.extend_from_slice(&rate.to_be_bytes());
                        config.extend_from_slice(&channels.to_be_bytes());
                    }
                    audio_config = Some(config);
                }
                if (rate, channels) != (audio_sr, audio_ch) { return Err(CoreError::Unsupported); }
                let off = audio_payload.len() as u64;
                audio_payload.extend_from_slice(raw);
                let duration = (samples * 1000 + i64::from(rate) / 2) / i64::from(rate);
                audio_raw.push((dts, off, raw.len() as u64, duration));
            }
            _ => {}
        }
        if video_raw.len() + audio_raw.len() > sample_count {
            if sample_count >= 8192 { return Err(CoreError::Budget); }
            last_dts = Some(dts);
        }
    }

    let video = match (video_codec, video_config) {
        (Some(codec), Some(configuration)) if !video_raw.is_empty() => {
            if configuration.len() > 65536 { return Err(CoreError::Budget); }
            let nal_len = match codec {
                MediaCodec::Hevc => crate::fmp4::hevc(&configuration)?,
                MediaCodec::H264 => crate::fmp4::avc(&configuration)?,
                MediaCodec::Av1 if configuration.len() >= 4 && configuration[0] == 0x81 => 0,
                MediaCodec::Vp9 if configuration.len() >= 12 && configuration[0] == 1 => 0,
                _ => return Err(CoreError::Unsupported),
            };
            let default_dur = if video_raw.len() >= 2 {
                let d = video_raw[1].0 - video_raw[0].0;
                if d > 0 { d } else { 33 }
            } else {
                33
            };
            let mut samples = Vec::with_capacity(video_raw.len());
            for (idx, &(dts, pts, off, len, independent)) in video_raw.iter().enumerate() {
                let duration = if idx + 1 < video_raw.len() {
                    let d = video_raw[idx + 1].0 - dts;
                    if d > 0 { d } else { default_dur }
                } else {
                    default_dur
                };
                let digest = Sha256::digest(&video_payload[off as usize..(off + len) as usize]).to_vec();
                samples.push(ParsedSample {
                    ordinal: idx as u32,
                    fragment: 0,
                    run: 1,
                    offset: off,
                    length: len,
                    dts,
                    pts,
                    duration,
                    flags: if independent { 0 } else { 0x10000 },
                    independent,
                    digest,
                });
            }
            let earliest_pts = samples.iter().map(|s| s.pts).min().ok_or(CoreError::Unsupported)?;
            let config_digest = Sha256::digest(&configuration).to_vec();
            let (width,height,color_info) = if matches!(codec, MediaCodec::Av1 | MediaCodec::Vp9) {
                let key = samples.iter().find(|s| s.independent)
                    .map(|s| &video_payload[s.offset as usize..(s.offset + s.length) as usize]);
                let parsed = if codec == MediaCodec::Av1 {
                    geometry::av1(&configuration[4..]).or_else(|| key.and_then(geometry::av1))
                } else { key.and_then(geometry::vp9) };
                let (width,height) = parsed.or_else(|| {
                    prior.filter(|p| key.is_none() && p.geometry_digest == config_digest).map(|p| p.dimensions)
                }).ok_or(CoreError::Unsupported)?;
                (width,height,None)
            } else { crate::ts::video_geometry(codec, &configuration)? };
            // VP9 vpcC does not encode frame dimensions. A new key frame
            // can require renderer reconfiguration even with identical vpcC.
            let init_digest = if matches!(codec, MediaCodec::Vp9 | MediaCodec::Av1) {
                Sha256::new().chain_update(&configuration).chain_update(width.to_be_bytes())
                    .chain_update(height.to_be_bytes()).finalize().to_vec()
            } else { config_digest.clone() };
            Some(DemuxedTrack {
                init: MediaInitialization {
                    track_id: 1,
                    kind: MediaKind::Video,
                    codec,
                    timescale: FLV_TIMESCALE,
                    digest: init_digest,
                    configuration_digest: config_digest,
                    configuration,
                    width, height,
                    sample_rate: 0,
                    channels: 0,
                    nal_length_bytes: nal_len,
                    default_duration: default_dur as u32,
                    default_size: 0,
                    default_flags: 0,
                    color_info,
                },
                payload: video_payload.into_boxed_slice(),
                samples,
                anchor: RationalTime { ticks: earliest_pts, scale: FLV_TIMESCALE, epoch: 0 },
            })
        }
        _ => None,
    };

    let audio = match (audio_codec, audio_config) {
        (Some(codec), Some(configuration)) if !audio_raw.is_empty() && audio_sr > 0 => {
            let mut samples = Vec::with_capacity(audio_raw.len());
            for (idx, &(dts, off, len, dur)) in audio_raw.iter().enumerate() {
                let digest = Sha256::digest(&audio_payload[off as usize..(off + len) as usize]).to_vec();
                samples.push(ParsedSample {
                    ordinal: idx as u32,
                    fragment: 0,
                    run: 1,
                    offset: off,
                    length: len,
                    dts,
                    pts: dts,
                    // Keep rounding local to the packet. Never bridge a real timestamp gap.
                    duration: audio_raw.get(idx + 1).map(|next| next.0 - dts)
                        .filter(|d| *d > 0 && (*d - dur).abs() <= 1).unwrap_or(dur.max(1)),
                    flags: 0,
                    independent: true,
                    digest,
                });
            }
            let earliest_pts = samples[0].pts;
            let config_digest = Sha256::digest(&configuration).to_vec();
            Some(DemuxedTrack {
                init: MediaInitialization {
                    track_id: 2,
                    kind: MediaKind::Audio,
                    codec,
                    timescale: FLV_TIMESCALE,
                    digest: config_digest.clone(),
                    configuration_digest: config_digest,
                    configuration,
                    width: 0,
                    height: 0,
                    sample_rate: audio_sr,
                    channels: audio_ch,
                    nal_length_bytes: 0,
                    default_duration: samples[0].duration as u32,
                    default_size: 0,
                    default_flags: 0,
                    color_info: None,
                },
                payload: audio_payload.into_boxed_slice(),
                samples,
                anchor: RationalTime { ticks: earliest_pts, scale: FLV_TIMESCALE, epoch: 0 },
            })
        }
        _ => None,
    };

    if video.is_none() && audio.is_none() {
        return Err(CoreError::Unsupported);
    }
    Ok(DemuxedTs { video, audio })
}

fn sign_extend_24(b0: u8, b1: u8, b2: u8) -> i64 {
    let raw = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
    if (raw & 0x0080_0000) != 0 {
        ((raw | 0xff00_0000) as i32) as i64
    } else {
        raw as i64
    }
}

// Preserve only codec sequence headers and the unfinished tag. A continuation
// never replays previous audio/video payloads or assumes an HTTP chunk boundary.
#[derive(Default)]
pub(crate) struct FlvTail {
    video: Vec<u8>,
    audio: Vec<u8>,
    partial: Vec<u8>,
    last_dts: Option<i64>,
    dimensions: (u32,u32),
    geometry_digest: Vec<u8>,
}

impl FlvTail {
    pub(crate) fn retained_bytes(&self) -> usize {
        self.video.capacity() + self.audio.capacity() + self.partial.capacity() + self.geometry_digest.capacity()
    }
}

pub(crate) fn stream_window(bytes: &[u8], previous: Option<&FlvTail>,
    cancelled: &dyn Fn() -> bool) -> Result<(DemuxedTs, FlvTail), CoreError> {
    let mut joined = Vec::new();
    let input = if let Some(tail) = previous {
        let size = tail.retained_bytes().checked_add(bytes.len()).and_then(|n| n.checked_add(13))
            .ok_or(CoreError::Overflow)?;
        if size > 24 * 1024 * 1024 { return Err(CoreError::Budget); }
        joined.try_reserve_exact(size).map_err(|_| CoreError::Allocation)?;
        let input = &mut joined;
        input.extend_from_slice(b"FLV\x01\x05\0\0\0\x09\0\0\0\0");
        input.extend_from_slice(&tail.video);
        input.extend_from_slice(&tail.audio);
        input.extend_from_slice(&tail.partial);
        input.extend_from_slice(bytes);
        joined.as_slice()
    } else { bytes };
    if input.len() > 24 * 1024 * 1024 { return Err(CoreError::Budget); }
    if !is_flv(input) || input.len() < 13 { return Err(CoreError::Extent); }
    let mut at = u32::from_be_bytes(input[5..9].try_into().unwrap()) as usize + 4;
    if at < 13 || at > input.len() { return Err(CoreError::Extent); }
    let mut next = FlvTail::default();
    let mut have_audio = false;
    let mut have_video = false;
    while at + 11 <= input.len() {
        if cancelled() { return Err(CoreError::Revoked); }
        let h = &input[at..];
        let size = u32::from_be_bytes([0, h[1], h[2], h[3]]) as usize;
        let end = at + 11 + size + 4;
        if end > input.len() { break; }
        let tag = &input[at..end];
        if size >= 2 {
            let body = &h[11..11+size];
            let header = match h[0] {
                9 if size > 5 => {
                    let extended = body[0] & 128 != 0;
                    let supported = if extended {
                        body[0] >> 4 != 13 && matches!(&body[1..5], b"avc1" | b"hvc1" | b"hev1" | b"av01" | b"vp09")
                    } else { matches!(body[0] & 15, 7 | 12) };
                    let kind = if extended { body[0] & 15 } else { body[1] };
                    if supported && matches!(kind, 1 | 3) { have_video = true; }
                    (supported && kind == 0).then_some((&mut next.video, have_video))
                }
                8 => match audio_tag(body) {
                    Some((MediaCodec::Aac | MediaCodec::Opus | MediaCodec::Flac, true, _)) => Some((&mut next.audio, have_audio)),
                    Some((_, false, _)) => { have_audio = true; None }
                    _ => None,
                },
                _ => None,
            };
            if let Some((target, started)) = header {
                if size > 65536 + 5 { return Err(CoreError::Budget); }
                // Never label frames from two configurations with the last
                // header. Keep the new header and its frames for the next call.
                if started && !target.is_empty() && &target[11..target.len()-4] != body { break; }
                *target = tag.to_vec();
            }
        }
        at = end;
    }
    next.partial = input[at..].to_vec();
    let tracks = demux_window(&input[..at], cancelled, previous)?;
    if let Some(v) = &tracks.video {
        if matches!(v.init.codec, MediaCodec::Av1 | MediaCodec::Vp9) {
            next.dimensions = (v.init.width, v.init.height);
            next.geometry_digest = v.init.configuration_digest.clone();
        }
    }
    if previous.is_none() {
        let expect_audio = (input[4] & 0x04) != 0;
        let expect_video = (input[4] & 0x01) != 0;
        if (expect_audio && tracks.audio.is_none()) || (expect_video && tracks.video.is_none())
            || (tracks.audio.is_none() && tracks.video.is_none()) {
            return Err(CoreError::Unsupported);
        }
    }
    // A continuation can end between the two tracks. Retain the VP9
    // dimensions through audio-only windows, never across a new config.
    if let Some(old) = previous.filter(|p| tracks.video.is_none() && p.video == next.video) {
        next.dimensions = old.dimensions;
        next.geometry_digest = old.geometry_digest.clone();
    }
    next.last_dts = [tracks.audio.as_ref(), tracks.video.as_ref()].into_iter().flatten()
        .filter_map(|t| t.samples.last().map(|s| s.dts)).max();
    Ok((tracks, next))
}

#[test]
fn enhanced_audio_skips_metadata_and_checks_frame_lengths() {
    assert!(audio_tag(b"\x94Opusmetadata").is_none());
    assert!(audio_tag(b"\x91mp4").is_none());
    assert!(audio_tag(b"\x91mp4a").is_none());
    assert!(audio_tag(b"\x91xxxxpayload").is_none());
    assert_eq!(audio_tag(b"\x91mp4adata"), Some((MediaCodec::Aac,false,b"data".as_slice())));
    assert_eq!(opus_samples(&[0xf8]), Some(960));
    assert_eq!(opus_samples(&[0xfb, 3]), Some(2880));
    assert_eq!(opus_samples(&[0xfb, 7]), None);
    assert_eq!(opus_samples(&[0xfb]), None);
    assert_eq!(opus_samples(&[0xfb, 0]), None);
}
