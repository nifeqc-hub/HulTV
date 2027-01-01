//! Pure-Rust Matroska / WebM (EBML) demuxer for VOD & live streams.
//! Supports H.264, HEVC, VP9, AV1, MPEG-2 video and AAC, Opus, AC-3, E-AC-3, MP3, MP2 audio.
//! Emits the exact DemuxedTs / DemuxedTrack structures used by ts.rs and flv.rs.

use crate::*;
use crate::ts::{DemuxedTrack, DemuxedTs};
use sha2::{Digest, Sha256};

const EBML_MAGIC: [u8; 4] = [0x1a, 0x45, 0xdf, 0xa3];
const ID_EBML: u32 = 0x1a45_dfa3;
const ID_SEGMENT: u32 = 0x1853_8067;
const ID_INFO: u32 = 0x1549_a966;
const ID_TIMESTAMP_SCALE: u32 = 0x002a_d7b1;
const ID_DURATION: u32 = 0x0000_4489;
const ID_TRACKS: u32 = 0x1654_ae6b;
const ID_TRACK_ENTRY: u32 = 0x0000_00ae;
const ID_TRACK_NUMBER: u32 = 0x0000_00d7;
const ID_TRACK_TYPE: u32 = 0x0000_0083;
const ID_CODEC_ID: u32 = 0x0000_0086;
const ID_CODEC_PRIVATE: u32 = 0x0000_63a2;
const ID_DEFAULT_DURATION: u32 = 0x0023_e383;
const ID_VIDEO: u32 = 0x0000_00e0;
const ID_PIXEL_WIDTH: u32 = 0x0000_00b0;
const ID_PIXEL_HEIGHT: u32 = 0x0000_00ba;
const ID_COLOUR: u32 = 0x0000_55b0;
const ID_MATRIX_COEFFS: u32 = 0x0000_55b1;
const ID_RANGE: u32 = 0x0000_55b9;
const ID_TRANSFER_CHARS: u32 = 0x0000_55ba;
const ID_PRIMARIES: u32 = 0x0000_55bb;
const ID_CONTENT_ENCODINGS: u32 = 0x0000_6d80;
const ID_CONTENT_ENCODING: u32 = 0x0000_6240;
const ID_CONTENT_ENCODING_TYPE: u32 = 0x0000_5033;
const ID_CONTENT_COMPRESSION: u32 = 0x0000_5034;
const ID_CONTENT_COMP_ALGO: u32 = 0x0000_4254;
const ID_CONTENT_COMP_SETTINGS: u32 = 0x0000_4255;
const ID_AUDIO: u32 = 0x0000_00e1;
const ID_SAMPLING_FREQ: u32 = 0x0000_00b5;
const ID_CHANNELS: u32 = 0x0000_009f;
const ID_BIT_DEPTH: u32 = 0x0000_6264;
const ID_CLUSTER: u32 = 0x1f43_b675;
const ID_CLUSTER_TS: u32 = 0x0000_00e7;
const ID_SIMPLE_BLOCK: u32 = 0x0000_00a3;
const ID_BLOCK_GROUP: u32 = 0x0000_00a0;
const ID_BLOCK: u32 = 0x0000_00a1;
const ID_BLOCK_DURATION: u32 = 0x0000_009b;
const ID_REFERENCE_BLOCK: u32 = 0x0000_00fb;

pub(crate) fn is_mkv(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[..4] == EBML_MAGIC
}

fn read_id(bytes: &[u8], pos: usize) -> Option<(u32, usize)> {
    let first = *bytes.get(pos)?;
    if first == 0 { return None; }
    let len = first.leading_zeros() as usize + 1;
    if len > 4 || pos + len > bytes.len() { return None; }
    let mut id = 0u32;
    for &b in &bytes[pos..pos + len] {
        id = (id << 8) | u32::from(b);
    }
    Some((id, pos + len))
}

fn read_vint(bytes: &[u8], pos: usize) -> Option<(Option<u64>, usize)> {
    let first = *bytes.get(pos)?;
    if first == 0 { return None; }
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || pos + len > bytes.len() { return None; }
    let mask = if len == 8 { 0u8 } else { (1u8 << (8 - len)) - 1 };
    let mut val = u64::from(first & mask);
    for &b in &bytes[pos + 1..pos + len] {
        val = (val << 8) | u64::from(b);
    }
    let all_ones = (1u64 << (7 * len)) - 1;
    let size = if val == all_ones { None } else { Some(val) };
    Some((size, pos + len))
}

fn read_signed_vint(bytes: &[u8], pos: usize) -> Option<(i64, usize)> {
    let first = *bytes.get(pos)?;
    if first == 0 { return None; }
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || pos + len > bytes.len() { return None; }
    let (raw, next) = read_vint(bytes, pos)?;
    let val = raw? as i64;
    let bias = (1i64 << (7 * len - 1)) - 1;
    Some((val - bias, next))
}

fn read_uint(bytes: &[u8]) -> u64 {
    let mut v = 0u64;
    for &b in bytes.iter().take(8) {
        v = (v << 8) | u64::from(b);
    }
    v
}

fn read_float(bytes: &[u8]) -> Option<f64> {
    match bytes.len() {
        4 => Some(f64::from(f32::from_be_bytes(bytes.try_into().ok()?))),
        8 => Some(f64::from_be_bytes(bytes.try_into().ok()?)),
        _ => None,
    }
}

#[derive(Clone)]
struct MkvTrackMeta {
    number: u64,
    kind: MediaKind,
    codec: MediaCodec,
    codec_id: String,
    private: Vec<u8>,
    strip_header: Vec<u8>,
    default_duration_ns: u64,
    width: u32,
    height: u32,
    sample_rate: u32,
    channels: u32,
    bit_depth: u32,
    color_info: Option<VideoColorInfo>,
}

fn map_codec(track_type: u64, codec_id: &str) -> Option<(MediaKind, MediaCodec)> {
    match (track_type, codec_id) {
        (1, "V_MPEG4/ISO/AVC") => Some((MediaKind::Video, MediaCodec::H264)),
        (1, "V_MPEGH/ISO/HEVC") => Some((MediaKind::Video, MediaCodec::Hevc)),
        (1, "V_VP9") => Some((MediaKind::Video, MediaCodec::Vp9)),
        (1, "V_AV1") => Some((MediaKind::Video, MediaCodec::Av1)),
        (1, "V_MPEG2") => Some((MediaKind::Video, MediaCodec::Mpeg2)),
        (2, id) if id == "A_AAC" || id.starts_with("A_AAC/") => Some((MediaKind::Audio, MediaCodec::Aac)),
        (2, "A_OPUS") => Some((MediaKind::Audio, MediaCodec::Opus)),
        (2, "A_AC3") => Some((MediaKind::Audio, MediaCodec::Ac3)),
        (2, "A_EAC3") => Some((MediaKind::Audio, MediaCodec::Eac3)),
        (2, "A_MPEG/L3") => Some((MediaKind::Audio, MediaCodec::Mp3)),
        (2, "A_MPEG/L2") => Some((MediaKind::Audio, MediaCodec::Mp2)),
        (2, "A_FLAC") => Some((MediaKind::Audio, MediaCodec::Flac)),
        (2, "A_PCM/INT/LIT" | "A_PCM/INT/BIG" | "A_PCM/FLOAT/IEEE") => Some((MediaKind::Audio, MediaCodec::Pcm)),
        (2, id) if id == "A_DTS" || id.starts_with("A_DTS/") => Some((MediaKind::Audio, MediaCodec::Dts)),
        _ => None,
    }
}

fn parse_track_entry(bytes: &[u8]) -> Option<MkvTrackMeta> {
    let mut pos = 0;
    let mut number = 0u64;
    let mut track_type = 0u64;
    let mut codec_id = String::new();
    let mut private = Vec::new();
    let mut strip_header = Vec::new();
    let mut default_duration_ns = 0u64;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut sample_rate = 0u32;
    let mut channels = 0u32;
    let mut bit_depth = 0u32;
    let mut color_info: Option<VideoColorInfo> = None;

    while pos < bytes.len() {
        let (id, after_id) = read_id(bytes, pos)?;
        let (size, start) = read_vint(bytes, after_id)?;
        let end = size.map(|s| start.saturating_add(s as usize)).unwrap_or(bytes.len()).min(bytes.len());
        let body = &bytes[start..end];
        match id {
            ID_TRACK_NUMBER => number = read_uint(body),
            ID_TRACK_TYPE => track_type = read_uint(body),
            ID_CODEC_ID => {
                if let Ok(s) = std::str::from_utf8(body) {
                    codec_id = s.trim_end_matches('\0').to_string();
                }
            }
            ID_CODEC_PRIVATE => {
                if body.len() <= 65_536 { private = body.to_vec(); }
            }
            ID_DEFAULT_DURATION => default_duration_ns = read_uint(body),
            ID_VIDEO => {
                let mut vpos = 0;
                while vpos < body.len() {
                    let Some((vid, va)) = read_id(body, vpos) else { break; };
                    let Some((vs, vstart)) = read_vint(body, va) else { break; };
                    let vend = vs.map(|s| vstart.saturating_add(s as usize)).unwrap_or(body.len()).min(body.len());
                    match vid {
                        ID_PIXEL_WIDTH => width = read_uint(&body[vstart..vend]) as u32,
                        ID_PIXEL_HEIGHT => height = read_uint(&body[vstart..vend]) as u32,
                        ID_COLOUR => {
                            let cbody = &body[vstart..vend];
                            let (mut primaries, mut transfer, mut matrix, mut full_range) = (0u16, 0u16, 0u16, false);
                            let mut cpos = 0;
                            while cpos < cbody.len() {
                                let Some((cid, ca)) = read_id(cbody, cpos) else { break; };
                                let Some((cs, cstart)) = read_vint(cbody, ca) else { break; };
                                let cend = cs.map(|s| cstart.saturating_add(s as usize)).unwrap_or(cbody.len()).min(cbody.len());
                                match cid {
                                    ID_PRIMARIES => primaries = read_uint(&cbody[cstart..cend]) as u16,
                                    ID_TRANSFER_CHARS => transfer = read_uint(&cbody[cstart..cend]) as u16,
                                    ID_MATRIX_COEFFS => matrix = read_uint(&cbody[cstart..cend]) as u16,
                                    ID_RANGE => full_range = read_uint(&cbody[cstart..cend]) == 2,
                                    _ => {}
                                }
                                cpos = cend;
                            }
                            if primaries != 0 || transfer != 0 || matrix != 0 {
                                color_info = Some(VideoColorInfo {
                                    dynamic_range: crate::fmp4::dynamic_range_from_transfer(transfer),
                                    primaries,
                                    transfer,
                                    matrix,
                                    full_range,
                                    mastering_display: None,
                                    content_light_level: None,
                                    dolby_vision_profile: None,
                                    dolby_vision_config: None,
                                });
                            }
                        }
                        _ => {}
                    }
                    vpos = vend;
                }
            }
            ID_CONTENT_ENCODINGS => {
                // Support Header Removal Compression (ContentCompAlgo = 3, default in mkvmerge);
                // reject encrypted or zlib/lzo compressed tracks cleanly instead of corrupting output.
                let mut epos = 0;
                while epos < body.len() {
                    let Some((eid, ea)) = read_id(body, epos) else { break; };
                    let Some((es, estart)) = read_vint(body, ea) else { break; };
                    let eend = es.map(|s| estart.saturating_add(s as usize)).unwrap_or(body.len()).min(body.len());
                    if eid == ID_CONTENT_ENCODING {
                        let enc = &body[estart..eend];
                        let mut enc_type = 0u64;
                        let mut comp_algo = 0u64;
                        let mut comp_settings: Option<&[u8]> = None;
                        let mut p = 0;
                        while p < enc.len() {
                            let Some((id2, a2)) = read_id(enc, p) else { break; };
                            let Some((s2, st2)) = read_vint(enc, a2) else { break; };
                            let en2 = s2.map(|s| st2.saturating_add(s as usize)).unwrap_or(enc.len()).min(enc.len());
                            match id2 {
                                ID_CONTENT_ENCODING_TYPE => enc_type = read_uint(&enc[st2..en2]),
                                ID_CONTENT_COMPRESSION => {
                                    let comp = &enc[st2..en2];
                                    let mut cp = 0;
                                    while cp < comp.len() {
                                        let Some((id3, a3)) = read_id(comp, cp) else { break; };
                                        let Some((s3, st3)) = read_vint(comp, a3) else { break; };
                                        let en3 = s3.map(|s| st3.saturating_add(s as usize)).unwrap_or(comp.len()).min(comp.len());
                                        match id3 {
                                            ID_CONTENT_COMP_ALGO => comp_algo = read_uint(&comp[st3..en3]),
                                            ID_CONTENT_COMP_SETTINGS => comp_settings = Some(&comp[st3..en3]),
                                            _ => {}
                                        }
                                        cp = en3;
                                    }
                                }
                                _ => {}
                            }
                            p = en2;
                        }
                        if enc_type != 0 || comp_algo != 3 { return None; }
                        if let Some(hdr) = comp_settings {
                            if hdr.len() > 64 { return None; }
                            strip_header = hdr.to_vec();
                        }
                    }
                    epos = eend;
                }
            }
            ID_AUDIO => {
                let mut apos = 0;
                while apos < body.len() {
                    let Some((aid, aa)) = read_id(body, apos) else { break; };
                    let Some((asize, astart)) = read_vint(body, aa) else { break; };
                    let aend = asize.map(|s| astart.saturating_add(s as usize)).unwrap_or(body.len()).min(body.len());
                    match aid {
                        ID_SAMPLING_FREQ => {
                            if let Some(f) = read_float(&body[astart..aend]) {
                                if f.is_finite() && f > 0.0 { sample_rate = f.round() as u32; }
                            }
                        }
                        ID_CHANNELS => channels = read_uint(&body[astart..aend]) as u32,
                        ID_BIT_DEPTH => bit_depth = read_uint(&body[astart..aend]) as u32,
                        _ => {}
                    }
                    apos = aend;
                }
            }
            _ => {}
        }
        pos = end;
    }

    if number == 0 { return None; }
    let (kind, codec) = map_codec(track_type, &codec_id)?;
    Some(MkvTrackMeta {
        number, kind, codec, codec_id, private, strip_header, default_duration_ns, width, height, sample_rate, channels, bit_depth, color_info,
    })
}

fn split_laced_frames<'a>(data: &'a [u8], lacing: u8) -> Option<Vec<&'a [u8]>> {
    if lacing == 0 { return Some(vec![data]); }
    let count = usize::from(*data.first()?) + 1;
    let mut pos = 1usize;
    let mut out = Vec::with_capacity(count);
    match lacing {
        // Xiph lacing
        1 => {
            let mut sizes = Vec::with_capacity(count - 1);
            for _ in 0..(count - 1) {
                let mut sz = 0usize;
                loop {
                    let b = *data.get(pos)?;
                    pos += 1;
                    sz = sz.checked_add(b as usize)?;
                    if b != 255 { break; }
                }
                sizes.push(sz);
            }
            for sz in sizes {
                let end = pos.checked_add(sz)?;
                out.push(data.get(pos..end)?);
                pos = end;
            }
            out.push(data.get(pos..)?);
        }
        // Fixed-size lacing
        2 => {
            let rem = data.len().checked_sub(pos)?;
            if rem % count != 0 { return None; }
            let sz = rem / count;
            for _ in 0..count {
                out.push(data.get(pos..pos + sz)?);
                pos += sz;
            }
        }
        // EBML lacing
        3 => {
            let (first_sz, next_pos) = read_vint(data, pos)?;
            let mut cur = first_sz? as i64;
            pos = next_pos;
            let mut sizes = Vec::with_capacity(count - 1);
            if cur < 0 { return None; }
            sizes.push(cur as usize);
            for _ in 1..(count - 1) {
                let (delta, np) = read_signed_vint(data, pos)?;
                pos = np;
                cur = cur.checked_add(delta)?;
                if cur < 0 { return None; }
                sizes.push(cur as usize);
            }
            for sz in sizes {
                let end = pos.checked_add(sz)?;
                out.push(data.get(pos..end)?);
                pos = end;
            }
            out.push(data.get(pos..)?);
        }
        _ => return None,
    }
    Some(out)
}

fn build_init(meta: &MkvTrackMeta, timescale: u32) -> Result<MediaInitialization, CoreError> {
    let mut config = meta.private.clone();
    let nal_length_bytes = match meta.codec {
        MediaCodec::H264 => {
            if config.len() < 7 || config[0] != 1 { return Err(CoreError::Unsupported); }
            u32::from((config[4] & 3) + 1)
        }
        MediaCodec::Hevc => {
            if config.len() < 23 || config[0] != 1 { return Err(CoreError::Unsupported); }
            u32::from((config[21] & 3) + 1)
        }
        MediaCodec::Vp9 => {
            if config.is_empty() {
                // Minimal ISO/IEC vpcC (version 1, profile 0, level 10, 8-bit 4:2:0, BT.709).
                config = vec![1, 0, 0, 0, 0, 10, 0x80, 1, 1, 1, 0, 0];
            }
            0
        }
        MediaCodec::Opus => {
            if config.is_empty() {
                let ch = meta.channels.clamp(1, 8) as u8;
                let mut head = Vec::with_capacity(19);
                head.extend_from_slice(b"OpusHead");
                head.push(1);
                head.push(ch);
                head.extend_from_slice(&312u16.to_le_bytes());
                head.extend_from_slice(&48_000u32.to_le_bytes());
                head.extend_from_slice(&0i16.to_le_bytes());
                head.push(0);
                config = head;
            }
            0
        }
        MediaCodec::Aac => {
            if config.is_empty() && meta.sample_rate > 0 {
                let rates = [96000u32, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];
                if let Some(freq_idx) = rates.iter().position(|&r| r == meta.sample_rate) {
                    let ch = (if meta.channels > 0 { meta.channels } else { 2 }).min(7) as u8;
                    let aot = 2u8; // AAC-LC
                    let fi = freq_idx as u8;
                    config = vec![(aot << 3) | (fi >> 1), ((fi & 1) << 7) | (ch << 3)];
                }
            }
            0
        }
        MediaCodec::Flac => {
            if config.len() == 34 {
                let mut hdr = Vec::with_capacity(42);
                hdr.extend_from_slice(b"fLaC");
                hdr.extend_from_slice(&[0x80, 0x00, 0x00, 0x22]);
                hdr.extend_from_slice(&config);
                config = hdr;
            }
            0
        }
        MediaCodec::Pcm => {
            let is_float = u8::from(meta.codec_id == "A_PCM/FLOAT/IEEE");
            let is_big_endian = u8::from(meta.codec_id == "A_PCM/INT/BIG");
            let default_bits = if is_float == 1 { 32 } else { 16 };
            let bits = (if meta.bit_depth > 0 { meta.bit_depth } else { default_bits }).clamp(8, 64) as u8;
            let is_signed = u8::from(bits > 8 || is_float == 1);
            config = vec![bits, is_big_endian, is_float, is_signed];
            0
        }
        _ => 0,
    };
    let (mut width, mut height, mut color_info) = (meta.width, meta.height, meta.color_info.clone());
    if meta.kind == MediaKind::Video {
        if let Ok((w, h, ci)) = crate::ts::video_geometry(meta.codec, &config) {
            if width == 0 { width = w; }
            if height == 0 { height = h; }
            if color_info.is_none() { color_info = ci; }
        }
        if width == 0 || height == 0 { return Err(CoreError::Unsupported); }
    }
    let sample_rate = if meta.kind == MediaKind::Audio {
        if meta.sample_rate > 0 { meta.sample_rate } else if meta.codec == MediaCodec::Opus { 48_000 } else { return Err(CoreError::Unsupported); }
    } else { 0 };
    let channels = if meta.kind == MediaKind::Audio {
        if meta.channels > 0 { meta.channels } else { 2 }
    } else { 0 };
    let digest = Sha256::digest(&config).to_vec();
    Ok(MediaInitialization {
        track_id: meta.number as u32,
        kind: meta.kind,
        codec: meta.codec,
        timescale,
        digest: digest.clone(),
        configuration_digest: digest,
        configuration: config,
        width,
        height,
        sample_rate,
        channels,
        nal_length_bytes,
        default_duration: 0,
        default_size: 0,
        default_flags: 0,
        color_info,
    })
}

/// Demuxes a Matroska / WebM (EBML) buffer into video and/or audio tracks.
pub(crate) fn demux_mkv(bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Result<DemuxedTs, CoreError> {
    if bytes.len() > 24 * 1024 * 1024 { return Err(CoreError::Budget); }
    if !is_mkv(bytes) { return Err(CoreError::Unsupported); }

    let mut pos = 0usize;
    let mut timestamp_scale_ns: u64 = 1_000_000;
    let mut video_meta: Option<MkvTrackMeta> = None;
    let mut audio_meta: Option<MkvTrackMeta> = None;

    struct RawSample { pts: i64, duration: Option<i64>, independent: bool, offset: u64, length: u64 }
    let mut v_payload = Vec::new();
    let mut a_payload = Vec::new();
    let mut v_raw: Vec<RawSample> = Vec::new();
    let mut a_raw: Vec<RawSample> = Vec::new();

    while pos < bytes.len() {
        if cancelled() { return Err(CoreError::Revoked); }
        let Some((id, after_id)) = read_id(bytes, pos) else { break; };
        let Some((size, start)) = read_vint(bytes, after_id) else { break; };
        let end = size.map(|s| start.saturating_add(s as usize)).unwrap_or(bytes.len()).min(bytes.len());
        if id == ID_EBML {
            pos = end;
            continue;
        }
        if id != ID_SEGMENT {
            pos = end;
            continue;
        }
        let mut seg_pos = start;
        while seg_pos < end {
            if cancelled() { return Err(CoreError::Revoked); }
            let Some((cid, ca)) = read_id(bytes, seg_pos) else { break; };
            let Some((csize, cstart)) = read_vint(bytes, ca) else { break; };
            let cend = csize.map(|s| cstart.saturating_add(s as usize)).unwrap_or(end).min(end);
            match cid {
                ID_INFO => {
                    let mut ip = cstart;
                    while ip < cend {
                        let Some((iid, ia)) = read_id(bytes, ip) else { break; };
                        let Some((isz, istart)) = read_vint(bytes, ia) else { break; };
                        let iend = isz.map(|s| istart.saturating_add(s as usize)).unwrap_or(cend).min(cend);
                        if iid == ID_TIMESTAMP_SCALE {
                            let scale = read_uint(&bytes[istart..iend]);
                            if scale > 0 { timestamp_scale_ns = scale; }
                        }
                        ip = iend;
                    }
                }
                ID_TRACKS => {
                    let mut tp = cstart;
                    while tp < cend {
                        let Some((tid, ta)) = read_id(bytes, tp) else { break; };
                        let Some((tsz, tstart)) = read_vint(bytes, ta) else { break; };
                        let tend = tsz.map(|s| tstart.saturating_add(s as usize)).unwrap_or(cend).min(cend);
                        if tid == ID_TRACK_ENTRY {
                            if let Some(meta) = parse_track_entry(&bytes[tstart..tend]) {
                                match meta.kind {
                                    MediaKind::Video if video_meta.is_none() => video_meta = Some(meta),
                                    MediaKind::Audio if audio_meta.is_none() => audio_meta = Some(meta),
                                    _ => {}
                                }
                            }
                        }
                        tp = tend;
                    }
                }
                ID_CLUSTER => {
                    let mut cluster_ts: i64 = 0;
                    let mut cp = cstart;
                    while cp < cend {
                        if cancelled() { return Err(CoreError::Revoked); }
                        let Some((bid, ba)) = read_id(bytes, cp) else { break; };
                        let Some((bsz, bstart)) = read_vint(bytes, ba) else { break; };
                        let bend = bsz.map(|s| bstart.saturating_add(s as usize)).unwrap_or(cend).min(cend);
                        let mut push_block = |block: &[u8], forced_key: Option<bool>, block_dur: Option<i64>| {
                            let Some((Some(track_num), after_tr)) = read_vint(block, 0) else { return; };
                            if after_tr + 3 > block.len() { return; }
                            let rel_ts = i16::from_be_bytes([block[after_tr], block[after_tr + 1]]) as i64;
                            let flags = block[after_tr + 2];
                            let keyframe = forced_key.unwrap_or((flags & 0x80) != 0);
                            let lacing = (flags >> 1) & 0x03;
                            let Some(frames) = split_laced_frames(&block[after_tr + 3..], lacing) else { return; };
                            let pts = cluster_ts.saturating_add(rel_ts);
                            if let Some(vm) = video_meta.as_ref().filter(|m| m.number == track_num) {
                                for (fi, frame) in frames.into_iter().enumerate() {
                                    if (frame.is_empty() && vm.strip_header.is_empty()) || v_raw.len() >= 4096 { continue; }
                                    let off = v_payload.len() as u64;
                                    if !vm.strip_header.is_empty() { v_payload.extend_from_slice(&vm.strip_header); }
                                    v_payload.extend_from_slice(frame);
                                    let len = (vm.strip_header.len() + frame.len()) as u64;
                                    v_raw.push(RawSample {
                                        pts, duration: block_dur, independent: keyframe && fi == 0,
                                        offset: off, length: len,
                                    });
                                }
                            } else if let Some(am) = audio_meta.as_ref().filter(|m| m.number == track_num) {
                                let n = frames.len().max(1) as i64;
                                let per = block_dur.map(|d| (d / n).max(1));
                                for (fi, frame) in frames.into_iter().enumerate() {
                                    if (frame.is_empty() && am.strip_header.is_empty()) || a_raw.len() >= 4096 { continue; }
                                    let off = a_payload.len() as u64;
                                    if !am.strip_header.is_empty() { a_payload.extend_from_slice(&am.strip_header); }
                                    a_payload.extend_from_slice(frame);
                                    let len = (am.strip_header.len() + frame.len()) as u64;
                                    a_raw.push(RawSample {
                                        pts: pts + fi as i64 * per.unwrap_or(20),
                                        duration: per,
                                        independent: true,
                                        offset: off, length: len,
                                    });
                                }
                            }
                        };
                        match bid {
                            ID_CLUSTER_TS => cluster_ts = read_uint(&bytes[bstart..bend]) as i64,
                            ID_SIMPLE_BLOCK => push_block(&bytes[bstart..bend], None, None),
                            ID_BLOCK_GROUP => {
                                let mut gp = bstart;
                                let mut blk: Option<&[u8]> = None;
                                let mut dur: Option<i64> = None;
                                let mut has_ref = false;
                                while gp < bend {
                                    let Some((gid, ga)) = read_id(bytes, gp) else { break; };
                                    let Some((gsz, gstart)) = read_vint(bytes, ga) else { break; };
                                    let gend = gsz.map(|s| gstart.saturating_add(s as usize)).unwrap_or(bend).min(bend);
                                    match gid {
                                        ID_BLOCK => blk = Some(&bytes[gstart..gend]),
                                        ID_BLOCK_DURATION => dur = Some(read_uint(&bytes[gstart..gend]) as i64),
                                        ID_REFERENCE_BLOCK => has_ref = true,
                                        _ => {}
                                    }
                                    gp = gend;
                                }
                                if let Some(b) = blk {
                                    push_block(b, Some(!has_ref), dur);
                                }
                            }
                            _ => {}
                        }
                        cp = bend;
                    }
                }
                _ => {}
            }
            seg_pos = cend;
        }
        pos = end;
    }

    let timescale = ((1_000_000_000u64 / timestamp_scale_ns.max(1)).clamp(1, 90_000)) as u32;
    let finalize = |meta: Option<MkvTrackMeta>, raw: Vec<RawSample>, payload: Vec<u8>| -> Result<Option<DemuxedTrack>, CoreError> {
        let Some(meta) = meta else { return Ok(None); };
        if raw.is_empty() { return Ok(None); }
        let init = build_init(&meta, timescale)?;
        let default_dur = if meta.default_duration_ns > 0 {
            ((meta.default_duration_ns / timestamp_scale_ns.max(1)).max(1)) as i64
        } else if meta.kind == MediaKind::Video {
            (i64::from(timescale) / 30).max(1)
        } else {
            (i64::from(timescale) * 20 / 1000).max(1)
        };
        let mut samples = Vec::with_capacity(raw.len());
        for (idx, s) in raw.iter().enumerate() {
            let dur = s.duration.filter(|&d| d > 0).unwrap_or_else(|| {
                raw.get(idx + 1)
                    .map(|n| n.pts.saturating_sub(s.pts))
                    .filter(|&d| d > 0)
                    .unwrap_or(default_dur)
            });
            let slice = &payload[s.offset as usize..(s.offset + s.length) as usize];
            samples.push(ParsedSample {
                ordinal: idx as u32,
                fragment: 0,
                run: 1,
                offset: s.offset,
                length: s.length,
                dts: s.pts,
                pts: s.pts,
                duration: dur,
                flags: 0,
                independent: s.independent,
                digest: Sha256::digest(slice).to_vec(),
            });
        }
        let earliest_pts = samples.iter().map(|s| s.pts).min().ok_or(CoreError::Unsupported)?;
        Ok(Some(DemuxedTrack {
            init,
            payload: payload.into_boxed_slice(),
            samples,
            anchor: RationalTime { ticks: earliest_pts, scale: timescale, epoch: 0 },
        }))
    };

    let video = finalize(video_meta, v_raw, v_payload)?;
    let audio = finalize(audio_meta, a_raw, a_payload)?;
    if video.is_none() && audio.is_none() {
        return Err(CoreError::Unsupported);
    }
    Ok(DemuxedTs { video, audio })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MkvCursor { TopLevel, Segment, Cluster }

/// Streaming state for multi-GB Matroska / WebM playback over bounded HTTP windows.
pub(crate) struct MkvStreamTail {
    residual: Vec<u8>,
    skip_remaining: u64,
    cursor: MkvCursor,
    cluster_remaining: Option<u64>,
    cluster_ts: i64,
    timestamp_scale_ns: u64,
    duration_ms: Option<u64>,
    video_meta: Option<MkvTrackMeta>,
    audio_meta: Option<MkvTrackMeta>,
}

impl MkvStreamTail {
    pub(crate) fn duration_ms(&self) -> Option<u64> { self.duration_ms }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.residual.capacity()
            + self.video_meta.as_ref().map_or(0, |m| m.private.capacity() + m.strip_header.capacity())
            + self.audio_meta.as_ref().map_or(0, |m| m.private.capacity() + m.strip_header.capacity())
    }
}

/// Demuxes a streaming window of a Matroska / WebM (EBML) stream of arbitrary total size.
/// Preserves track headers, cluster timestamp, skip offsets, and partial trailing blocks across windows.
pub(crate) fn demux_mkv_window(
    bytes: &[u8],
    prior: Option<&MkvStreamTail>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(Option<DemuxedTs>, MkvStreamTail), CoreError> {
    if cancelled() { return Err(CoreError::Revoked); }
    let mut tail = match prior {
        Some(p) => MkvStreamTail {
            residual: Vec::new(),
            skip_remaining: p.skip_remaining,
            cursor: p.cursor,
            cluster_remaining: p.cluster_remaining,
            cluster_ts: p.cluster_ts,
            timestamp_scale_ns: p.timestamp_scale_ns,
            duration_ms: p.duration_ms,
            video_meta: p.video_meta.clone(),
            audio_meta: p.audio_meta.clone(),
        },
        None => {
            if !is_mkv(bytes) { return Err(CoreError::Unsupported); }
            MkvStreamTail {
                residual: Vec::new(),
                skip_remaining: 0,
                cursor: MkvCursor::TopLevel,
                cluster_remaining: None,
                cluster_ts: 0,
                timestamp_scale_ns: 1_000_000,
                duration_ms: None,
                video_meta: None,
                audio_meta: None,
            }
        }
    };

    let mut input = bytes;
    if tail.skip_remaining > 0 {
        let take = (tail.skip_remaining as usize).min(input.len());
        tail.skip_remaining -= take as u64;
        if tail.cursor == MkvCursor::Cluster {
            if let Some(rem) = &mut tail.cluster_remaining {
                *rem = rem.saturating_sub(take as u64);
                if *rem == 0 { tail.cursor = MkvCursor::Segment; }
            }
        }
        input = &input[take..];
        if input.is_empty() {
            return Ok((None, tail));
        }
    }

    let mut combined = Vec::new();
    let buf: &[u8] = if let Some(prev) = prior.filter(|p| !p.residual.is_empty()) {
        combined.try_reserve_exact(prev.residual.len().checked_add(input.len()).ok_or(CoreError::Overflow)?)
            .map_err(|_| CoreError::Allocation)?;
        combined.extend_from_slice(&prev.residual);
        combined.extend_from_slice(input);
        &combined
    } else {
        input
    };

    struct RawSample { pts: i64, duration: Option<i64>, independent: bool, offset: u64, length: u64 }
    let mut v_payload = Vec::new();
    let mut a_payload = Vec::new();
    let mut v_raw: Vec<RawSample> = Vec::new();
    let mut a_raw: Vec<RawSample> = Vec::new();
    let mut pos = 0usize;

    while pos < buf.len() {
        if cancelled() { return Err(CoreError::Revoked); }
        if tail.cursor == MkvCursor::Cluster && tail.cluster_remaining == Some(0) {
            tail.cursor = MkvCursor::Segment;
            tail.cluster_remaining = None;
        }
        let Some((id, after_id)) = read_id(buf, pos) else {
            if buf.len() - pos < 12 { break; }
            return Err(CoreError::Unsupported);
        };
        let Some((size, start)) = read_vint(buf, after_id) else {
            if buf.len() - pos < 12 { break; }
            return Err(CoreError::Unsupported);
        };
        let hdr_len = (start - pos) as u64;

        match tail.cursor {
            MkvCursor::TopLevel => {
                if id == ID_SEGMENT {
                    tail.cursor = MkvCursor::Segment;
                    pos = start;
                    continue;
                }
                let sz = size.ok_or(CoreError::Unsupported)?;
                let avail = (buf.len() - start) as u64;
                if sz <= avail {
                    pos = start + sz as usize;
                } else {
                    tail.skip_remaining = sz - avail;
                    pos = buf.len();
                    break;
                }
            }
            MkvCursor::Segment => {
                match id {
                    ID_CLUSTER => {
                        tail.cursor = MkvCursor::Cluster;
                        tail.cluster_remaining = size;
                        tail.cluster_ts = 0;
                        pos = start;
                    }
                    ID_INFO => {
                        let sz = size.ok_or(CoreError::Unsupported)?;
                        if sz > 512 * 1024 { return Err(CoreError::Budget); }
                        let end = start.checked_add(sz as usize).ok_or(CoreError::Overflow)?;
                        if end > buf.len() { break; }
                        let mut ip = start;
                        let mut raw_duration: Option<f64> = None;
                        while ip < end {
                            let Some((iid, ia)) = read_id(buf, ip) else { break; };
                            let Some((isz, istart)) = read_vint(buf, ia) else { break; };
                            let iend = isz.map(|s| istart.saturating_add(s as usize)).unwrap_or(end).min(end);
                            if iid == ID_TIMESTAMP_SCALE {
                                let scale = read_uint(&buf[istart..iend]);
                                if scale > 0 { tail.timestamp_scale_ns = scale; }
                            } else if iid == ID_DURATION {
                                raw_duration = read_float(&buf[istart..iend]).filter(|f| f.is_finite() && *f > 0.0);
                            }
                            ip = iend;
                        }
                        if let Some(d) = raw_duration {
                            let ms = d * (tail.timestamp_scale_ns as f64) / 1_000_000.0;
                            if ms.is_finite() && ms > 0.0 && ms < (u64::MAX as f64) {
                                tail.duration_ms = Some(ms.round() as u64);
                            }
                        }
                        pos = end;
                    }
                    ID_TRACKS => {
                        let sz = size.ok_or(CoreError::Unsupported)?;
                        if sz > 512 * 1024 { return Err(CoreError::Budget); }
                        let end = start.checked_add(sz as usize).ok_or(CoreError::Overflow)?;
                        if end > buf.len() { break; }
                        let mut tp = start;
                        while tp < end {
                            let Some((tid, ta)) = read_id(buf, tp) else { break; };
                            let Some((tsz, tstart)) = read_vint(buf, ta) else { break; };
                            let tend = tsz.map(|s| tstart.saturating_add(s as usize)).unwrap_or(end).min(end);
                            if tid == ID_TRACK_ENTRY {
                                if let Some(meta) = parse_track_entry(&buf[tstart..tend]) {
                                    match meta.kind {
                                        MediaKind::Video if tail.video_meta.is_none() => tail.video_meta = Some(meta),
                                        MediaKind::Audio if tail.audio_meta.is_none() => tail.audio_meta = Some(meta),
                                        _ => {}
                                    }
                                }
                            }
                            tp = tend;
                        }
                        pos = end;
                    }
                    _ => {
                        let sz = size.ok_or(CoreError::Unsupported)?;
                        let avail = (buf.len() - start) as u64;
                        if sz <= avail {
                            pos = start + sz as usize;
                        } else {
                            tail.skip_remaining = sz - avail;
                            pos = buf.len();
                            break;
                        }
                    }
                }
            }
            MkvCursor::Cluster => {
                // Unknown-size Cluster ends when a new Segment-level element begins.
                if tail.cluster_remaining.is_none()
                    && matches!(id, ID_CLUSTER | ID_INFO | ID_TRACKS | 0x114d_9b74 | 0x1c53_bb6b | 0x1254_c367 | 0x1043_a770 | 0x1941_a469)
                {
                    tail.cursor = MkvCursor::Segment;
                    continue;
                }
                let sz = size.ok_or(CoreError::Unsupported)?;
                let mut push_block = |block: &[u8], forced_key: Option<bool>, block_dur: Option<i64>| {
                    let Some((Some(track_num), after_tr)) = read_vint(block, 0) else { return; };
                    if after_tr + 3 > block.len() { return; }
                    let rel_ts = i16::from_be_bytes([block[after_tr], block[after_tr + 1]]) as i64;
                    let flags = block[after_tr + 2];
                    let keyframe = forced_key.unwrap_or((flags & 0x80) != 0);
                    let lacing = (flags >> 1) & 0x03;
                    let Some(frames) = split_laced_frames(&block[after_tr + 3..], lacing) else { return; };
                    let pts = tail.cluster_ts.saturating_add(rel_ts);
                    if let Some(vm) = tail.video_meta.as_ref().filter(|m| m.number == track_num) {
                        for (fi, frame) in frames.into_iter().enumerate() {
                            if (frame.is_empty() && vm.strip_header.is_empty()) || v_raw.len() >= 4096 { continue; }
                            let off = v_payload.len() as u64;
                            if !vm.strip_header.is_empty() { v_payload.extend_from_slice(&vm.strip_header); }
                            v_payload.extend_from_slice(frame);
                            let len = (vm.strip_header.len() + frame.len()) as u64;
                            v_raw.push(RawSample {
                                pts, duration: block_dur, independent: keyframe && fi == 0,
                                offset: off, length: len,
                            });
                        }
                    } else if let Some(am) = tail.audio_meta.as_ref().filter(|m| m.number == track_num) {
                        let n = frames.len().max(1) as i64;
                        let per = block_dur.map(|d| (d / n).max(1));
                        for (fi, frame) in frames.into_iter().enumerate() {
                            if (frame.is_empty() && am.strip_header.is_empty()) || a_raw.len() >= 4096 { continue; }
                            let off = a_payload.len() as u64;
                            if !am.strip_header.is_empty() { a_payload.extend_from_slice(&am.strip_header); }
                            a_payload.extend_from_slice(frame);
                            let len = (am.strip_header.len() + frame.len()) as u64;
                            a_raw.push(RawSample {
                                pts: pts + fi as i64 * per.unwrap_or(20),
                                duration: per,
                                independent: true,
                                offset: off, length: len,
                            });
                        }
                    }
                };
                match id {
                    ID_CLUSTER_TS | ID_SIMPLE_BLOCK | ID_BLOCK_GROUP => {
                        if sz > 4 * 1024 * 1024 { return Err(CoreError::Budget); }
                        let end = start.checked_add(sz as usize).ok_or(CoreError::Overflow)?;
                        if end > buf.len() { break; }
                        match id {
                            ID_CLUSTER_TS => tail.cluster_ts = read_uint(&buf[start..end]) as i64,
                            ID_SIMPLE_BLOCK => push_block(&buf[start..end], None, None),
                            ID_BLOCK_GROUP => {
                                let mut gp = start;
                                let mut blk: Option<&[u8]> = None;
                                let mut dur: Option<i64> = None;
                                let mut has_ref = false;
                                while gp < end {
                                    let Some((gid, ga)) = read_id(buf, gp) else { break; };
                                    let Some((gsz, gstart)) = read_vint(buf, ga) else { break; };
                                    let gend = gsz.map(|s| gstart.saturating_add(s as usize)).unwrap_or(end).min(end);
                                    match gid {
                                        ID_BLOCK => blk = Some(&buf[gstart..gend]),
                                        ID_BLOCK_DURATION => dur = Some(read_uint(&buf[gstart..gend]) as i64),
                                        ID_REFERENCE_BLOCK => has_ref = true,
                                        _ => {}
                                    }
                                    gp = gend;
                                }
                                if let Some(b) = blk { push_block(b, Some(!has_ref), dur); }
                            }
                            _ => {}
                        }
                        if let Some(rem) = &mut tail.cluster_remaining {
                            *rem = rem.saturating_sub(hdr_len.saturating_add(sz));
                        }
                        pos = end;
                    }
                    _ => {
                        let avail = (buf.len() - start) as u64;
                        if sz <= avail {
                            if let Some(rem) = &mut tail.cluster_remaining {
                                *rem = rem.saturating_sub(hdr_len.saturating_add(sz));
                            }
                            pos = start + sz as usize;
                        } else {
                            if let Some(rem) = &mut tail.cluster_remaining {
                                *rem = rem.saturating_sub(hdr_len.saturating_add(avail));
                            }
                            tail.skip_remaining = sz - avail;
                            pos = buf.len();
                            break;
                        }
                    }
                }
            }
        }
    }

    tail.residual = buf[pos..].to_vec();
    if v_raw.is_empty() && a_raw.is_empty() {
        return Ok((None, tail));
    }

    let timescale = ((1_000_000_000u64 / tail.timestamp_scale_ns.max(1)).clamp(1, 90_000)) as u32;
    let finalize = |meta: Option<&MkvTrackMeta>, raw: Vec<RawSample>, payload: Vec<u8>| -> Result<Option<DemuxedTrack>, CoreError> {
        let Some(meta) = meta else { return Ok(None); };
        if raw.is_empty() { return Ok(None); }
        let init = build_init(meta, timescale)?;
        let default_dur = if meta.default_duration_ns > 0 {
            ((meta.default_duration_ns / tail.timestamp_scale_ns.max(1)).max(1)) as i64
        } else if meta.kind == MediaKind::Video {
            (i64::from(timescale) / 30).max(1)
        } else {
            (i64::from(timescale) * 20 / 1000).max(1)
        };
        let mut samples = Vec::with_capacity(raw.len());
        for (idx, s) in raw.iter().enumerate() {
            let dur = s.duration.filter(|&d| d > 0).unwrap_or_else(|| {
                raw.get(idx + 1)
                    .map(|n| n.pts.saturating_sub(s.pts))
                    .filter(|&d| d > 0)
                    .unwrap_or(default_dur)
            });
            let slice = &payload[s.offset as usize..(s.offset + s.length) as usize];
            samples.push(ParsedSample {
                ordinal: idx as u32,
                fragment: 0,
                run: 1,
                offset: s.offset,
                length: s.length,
                dts: s.pts,
                pts: s.pts,
                duration: dur,
                flags: 0,
                independent: s.independent,
                digest: Sha256::digest(slice).to_vec(),
            });
        }
        let earliest_pts = samples.iter().map(|s| s.pts).min().ok_or(CoreError::Unsupported)?;
        Ok(Some(DemuxedTrack {
            init,
            payload: payload.into_boxed_slice(),
            samples,
            anchor: RationalTime { ticks: earliest_pts, scale: timescale, epoch: 0 },
        }))
    };

    let video = finalize(tail.video_meta.as_ref(), v_raw, v_payload)?;
    let audio = finalize(tail.audio_meta.as_ref(), a_raw, a_payload)?;
    if video.is_none() && audio.is_none() {
        return Ok((None, tail));
    }
    Ok((Some(DemuxedTs { video, audio }), tail))
}
