//! Pure-Rust MPEG-TS (ISO/IEC 13818-1) demuxer for live IPTV / HLS-TS segments.
//! Supports H.264 (0x1B), HEVC (0x24), ADTS AAC (0x0F), LATM/LOAS AAC (0x11),
//! MP2/MP3 (0x03/0x04), AC-3 (0x81 / DVB 0x6A), and E-AC-3 (0x87 / DVB 0x7A).
//! Outputs length-prefixed video AUs + avcC/hvcC and raw audio AUs + codec config,
//! matching the exact MediaInitialization / ParsedSample format used by fMP4.

use crate::*;
use sha2::{Digest, Sha256};

const TS_PACKET_SIZE: usize = 188;
const TS_SYNC_BYTE: u8 = 0x47;
pub(crate) const TS_TIMESCALE: u32 = 90_000;
const TS_33_MOD: i64 = 1i64 << 33;
const TS_33_HALF: i64 = 1i64 << 32;
const STREAM_TYPE_MPEG2_VIDEO: u8 = 0x02;
const STREAM_TYPE_H264: u8 = 0x1B;
const STREAM_TYPE_HEVC: u8 = 0x24;
const STREAM_TYPE_AAC_ADTS: u8 = 0x0F;
const STREAM_TYPE_AAC_LATM: u8 = 0x11;
const STREAM_TYPE_MPEG1_AUDIO: u8 = 0x03;
const STREAM_TYPE_MPEG2_AUDIO: u8 = 0x04;
const STREAM_TYPE_PRIVATE_DATA: u8 = 0x06;
const STREAM_TYPE_HDMV_LPCM: u8 = 0x80;
const STREAM_TYPE_AC3: u8 = 0x81;
const STREAM_TYPE_DTS: u8 = 0x82;
const STREAM_TYPE_DTS_HD: u8 = 0x85;
const STREAM_TYPE_DTS_HD_MA: u8 = 0x86;
const STREAM_TYPE_EAC3: u8 = 0x87;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TsAudioFormat {
    AdtsAac,
    LatmAac,
    Mp3,
    Ac3,
    Eac3,
    Opus,
    Pcm,
    Dts,
}

const ADTS_SAMPLE_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

pub(crate) struct DemuxedTrack {
    pub init: MediaInitialization,
    pub payload: Box<[u8]>,
    pub samples: Vec<ParsedSample>,
    pub anchor: RationalTime,
}

pub(crate) struct DemuxedTs {
    pub video: Option<DemuxedTrack>,
    pub audio: Option<DemuxedTrack>,
}

mod transport;
pub(crate) use transport::{continue_window, demux_ts, demux_ts_prefix, demux_ts_tail, demux_ts_with_fallback, direct_window, TsStreamTailState};

#[derive(Clone)]
struct PesPacket {
    pts: i64,
    dts: i64,
    // A retry checkpoint shares complete payloads, never mutable packet assembly.
    data: std::sync::Arc<[u8]>,
}

#[derive(Clone)]
struct PesAccumulator {
    current: Vec<u8>,
    started: bool,
    last_dts: Option<i64>,
    completed: Vec<PesPacket>,
}

impl PesAccumulator {
    fn new() -> Self {
        Self { current: Vec::new(), started: false, last_dts: None, completed: Vec::new() }
    }

    fn push(&mut self, pusi: bool, payload: &[u8]) -> Result<(), CoreError> {
        if pusi {
            if self.started && !self.current.is_empty() {
                self.flush_current()?;
            }
            self.current.clear();
            self.started = true;
        }
        if self.started {
            if self.current.len() + payload.len() > 24 * 1024 * 1024 {
                return Err(CoreError::Budget);
            }
            self.current.extend_from_slice(payload);
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), CoreError> {
        if self.started && !self.current.is_empty() {
            self.flush_current()?;
            self.current.clear();
        }
        Ok(())
    }

    fn flush_current(&mut self) -> Result<(), CoreError> {
        let buf = &self.current;
        if buf.len() < 9 || buf[0] != 0 || buf[1] != 0 || buf[2] != 1 {
            return Ok(());
        }
        let flags2 = buf[7];
        let header_len = buf[8] as usize;
        let payload_start = 9 + header_len;
        if payload_start >= buf.len() {
            return Ok(());
        }
        let pts_dts_flags = (flags2 >> 6) & 0x03;
        let (raw_pts, raw_dts) = match pts_dts_flags {
            0b10 if header_len >= 5 => {
                let p = parse_ts_33(&buf[9..14])?;
                (p, p)
            }
            0b11 if header_len >= 10 => {
                let p = parse_ts_33(&buf[9..14])?;
                let d = parse_ts_33(&buf[14..19])?;
                (p, d)
            }
            _ => return Ok(()),
        };
        let dts = match self.last_dts {
            Some(prev) => unwrap_ts_33(raw_dts, prev),
            None => raw_dts,
        };
        let pts = unwrap_ts_33(raw_pts, dts);
        self.last_dts = Some(dts);
        self.completed.push(PesPacket {
            pts,
            dts,
            data: std::sync::Arc::from(&buf[payload_start..]),
        });
        Ok(())
    }
}

fn unwrap_ts_33(raw: i64, reference: i64) -> i64 {
    let base = reference.div_euclid(TS_33_MOD) * TS_33_MOD;
    let mut value = base + raw;
    if value - reference < -TS_33_HALF {
        value += TS_33_MOD;
    } else if value - reference > TS_33_HALF {
        value -= TS_33_MOD;
    }
    value
}

pub(crate) fn unwrap_ts_33_diff(a: i64, b: i64) -> i64 {
    let mut diff = a.saturating_sub(b);
    if diff < -TS_33_HALF {
        diff += TS_33_MOD;
    } else if diff > TS_33_HALF {
        diff -= TS_33_MOD;
    }
    diff
}

fn parse_ts_33(b: &[u8]) -> Result<i64, CoreError> {
    if b.len() < 5 { return Err(CoreError::Extent); }
    let hi = u64::from((b[0] >> 1) & 0x07) << 30;
    let mid1 = u64::from(b[1]) << 22;
    let mid2 = u64::from((b[2] >> 1) & 0x7f) << 15;
    let lo1 = u64::from(b[3]) << 7;
    let lo2 = u64::from((b[4] >> 1) & 0x7f);
    Ok((hi | mid1 | mid2 | lo1 | lo2) as i64)
}

pub(crate) fn is_mpeg_ts(bytes: &[u8]) -> bool {
    transport::layout(bytes).is_some()
}

fn annex_b_starts(data: &[u8]) -> Vec<(usize, usize)> {
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
                continue;
            }
            if i + 4 <= data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                starts.push((i, i + 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }
    starts
}

fn split_annex_b_nals(data: &[u8]) -> Vec<&[u8]> {
    let starts = annex_b_starts(data);
    let mut nals = Vec::with_capacity(starts.len());
    for idx in 0..starts.len() {
        let (_, body_start) = starts[idx];
        let body_end = if idx + 1 < starts.len() { starts[idx + 1].0 } else { data.len() };
        if body_end > body_start {
            nals.push(&data[body_start..body_end]);
        }
    }
    nals
}

// A PES can begin with the tail of the previous picture. The AUD, rather
// than the PES header, marks the access-unit boundary when the stream has it.
fn avc_access_units(
    packets: Vec<PesPacket>, pending: &mut Option<PesPacket>, final_part: bool,
) -> Result<Vec<PesPacket>, CoreError> {
    if pending.is_none() && !packets.iter().any(|p| p.data.windows(4)
        .any(|n| n[..3] == [0, 0, 1] && n[3] & 31 == 9)) {
        return Ok(packets);
    }
    let input: Vec<_> = pending.take().into_iter().chain(packets).collect();
    let total = input.iter().try_fold(0usize, |n, p| n.checked_add(p.data.len()).ok_or(CoreError::Budget))?;
    if total > 24 * 1024 * 1024 { return Err(CoreError::Budget); }
    let mut bytes = Vec::with_capacity(total);
    let mut starts = Vec::with_capacity(input.len());
    for packet in &input {
        starts.push(bytes.len());
        bytes.extend_from_slice(&packet.data);
    }
    let delimiters: Vec<_> = annex_b_starts(&bytes).into_iter()
        .filter(|&(_, header)| bytes.get(header).is_some_and(|b| b & 31 == 9)).collect();
    let mut output = Vec::with_capacity(delimiters.len());
    for (i, &(start, header)) in delimiters.iter().enumerate() {
        let packet = &input[starts.partition_point(|offset| *offset <= header) - 1];
        let end = delimiters.get(i + 1).map_or(bytes.len(), |next| next.0);
        let unit = PesPacket { pts: packet.pts, dts: packet.dts, data: std::sync::Arc::from(&bytes[start..end]) };
        if i + 1 == delimiters.len() && !final_part { *pending = Some(unit); }
        else { output.push(unit); }
    }
    Ok(output)
}

#[test]
fn avc_access_unit_retains_slices_from_the_following_pes() {
    let pes = |pts, data: &[u8]| PesPacket { pts, dts: pts, data: std::sync::Arc::from(data) };
    let mut pending = None;
    let first = pes(10, &[0, 0, 1, 9, 0xf0, 0, 0, 1, 0x65, 1]);
    let second = pes(20, &[2, 3, 0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 0x41, 4]);
    let output = avc_access_units(vec![first, second], &mut pending, false).unwrap();
    assert_eq!(output.len(), 1);
    assert_eq!(output[0].pts, 10);
    assert_eq!(&output[0].data[5..], &[0, 0, 1, 0x65, 1, 2, 3]);
    let tail = pes(30, &[5, 6, 0, 0, 1, 9, 0xf0, 0, 0, 1, 0x41, 7]);
    let output = avc_access_units(vec![tail], &mut pending, true).unwrap();
    assert_eq!(output.iter().map(|unit| unit.pts).collect::<Vec<_>>(), [20, 30]);
    assert_eq!(&output[0].data[6..], &[0, 0, 1, 0x41, 4, 5, 6]);
    assert!(pending.is_none());
}

fn build_avcc(sps: &[u8], pps: &[u8]) -> Result<Vec<u8>, CoreError> {
    if sps.len() < 4 || pps.is_empty() || sps.len() > u16::MAX as usize || pps.len() > u16::MAX as usize {
        return Err(CoreError::Unsupported);
    }
    let mut out = Vec::with_capacity(11 + sps.len() + pps.len());
    out.push(1);
    out.push(sps[1]);
    out.push(sps[2]);
    out.push(sps[3]);
    out.push(0xff); // 4-byte NAL length prefix
    out.push(0xe1); // 1 SPS
    out.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    out.extend_from_slice(sps);
    out.push(1);    // 1 PPS
    out.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    out.extend_from_slice(pps);
    Ok(out)
}

mod video_sps;

pub(crate) struct HevcSpsInfo {
    pub width: u32,
    pub height: u32,
    temporal: u8,
    pub ptl_bytes: [u8; 12],
    pub chroma_format_idc: u8,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub vui_color: Option<(u16, u16, u16, bool)>,
}

pub(crate) fn strip_emulation_prevention(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut i = 0;
    while i < nal.len() {
        if i + 2 < nal.len() && nal[i] == 0 && nal[i + 1] == 0 && nal[i + 2] == 3 {
            out.push(0);
            out.push(0);
            i += 3;
        } else {
            out.push(nal[i]);
            i += 1;
        }
    }
    out
}

fn read_ue(br: &mut BitReader<'_>) -> Option<u32> {
    let mut zeros = 0usize;
    while zeros < 32 {
        let bit = br.read_bits(1)?;
        if bit == 1 { break; }
        zeros += 1;
    }
    if zeros == 32 { return None; }
    if zeros == 0 { return Some(0); }
    let suffix = br.read_bits(zeros)?;
    Some((1u32 << zeros) - 1 + suffix)
}

/// Parses HEVC SPS NAL (including 2-byte NAL header) to extract real Profile/Tier/Level,
/// chroma format, bit depth (8/10-bit Main10), and optional VUI color primaries/transfer/matrix.
pub(crate) fn parse_hevc_sps_info(sps_nal: &[u8]) -> Option<HevcSpsInfo> {
    if sps_nal.len() < 16 || sps_nal[0] & 0xfe != 66 || sps_nal[1] & 7 == 0 { return None; }
    let rbsp = strip_emulation_prevention(&sps_nal[2..]);
    let mut br = BitReader::new(&rbsp);
    let _vps_id = br.read_bits(4)?;
    let max_sub_layers_minus1 = br.read_bits(3)? as usize;
    if max_sub_layers_minus1 > 6 { return None; }
    let temporal = ((max_sub_layers_minus1 as u8 + 1) << 3) | (br.read_bits(1)? as u8) << 2;

    // profile_tier_level (12 bytes = 96 bits): general_profile_space(2) + tier(1) + idc(5)
    // + compat(32) + constraint(48) + general_level_idc(8)
    let mut ptl = [0u8; 12];
    for slot in &mut ptl {
        *slot = br.read_bits(8)? as u8;
    }
    let mut sub_profile = [false; 8];
    let mut sub_level = [false; 8];
    for i in 0..max_sub_layers_minus1.min(8) {
        sub_profile[i] = br.read_bits(1)? != 0;
        sub_level[i] = br.read_bits(1)? != 0;
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1..8 {
            br.skip_bits(2)?;
        }
    }
    for i in 0..max_sub_layers_minus1.min(8) {
        if sub_profile[i] { br.skip_bits(88)?; }
        if sub_level[i] { br.skip_bits(8)?; }
    }

    let _sps_id = read_ue(&mut br)?;
    let chroma = read_ue(&mut br)?;
    if chroma > 3 { return None; }
    let chroma_format_idc = chroma as u8;
    let separate = chroma == 3 && br.read_bits(1)? == 1;
    let width = read_ue(&mut br)?;
    let height = read_ue(&mut br)?;
    let (width,height) = video_sps::crop(&mut br,width,height,if separate { 0 } else { chroma },1)?;
    let bit_depth_luma_minus8 = u8::try_from(read_ue(&mut br)?).ok()?;
    let bit_depth_chroma_minus8 = u8::try_from(read_ue(&mut br)?).ok()?;
    if bit_depth_luma_minus8 > 7 || bit_depth_chroma_minus8 > 7 { return None; }

    // Best-effort VUI scan: skip remaining SPS fields to read colour_primaries/transfer/matrix.
    let vui_color = parse_hevc_sps_vui_color(&mut br, max_sub_layers_minus1);

    Some(HevcSpsInfo {
        width, height, temporal, ptl_bytes: ptl,
        chroma_format_idc,
        bit_depth_luma_minus8,
        bit_depth_chroma_minus8,
        vui_color,
    })
}

fn parse_hevc_sps_vui_color(br: &mut BitReader<'_>, max_sub_layers_minus1: usize) -> Option<(u16, u16, u16, bool)> {
    let log2_max_poc_minus4 = read_ue(br)?;
    let sub_layer_ordering_info = br.read_bits(1)? != 0;
    let start_layer = if sub_layer_ordering_info { 0 } else { max_sub_layers_minus1 };
    for _ in start_layer..=max_sub_layers_minus1 {
        read_ue(br)?;
        read_ue(br)?;
        read_ue(br)?;
    }
    read_ue(br)?; // log2_min_luma_coding_block_size_minus3
    read_ue(br)?; // log2_diff_max_min_luma_coding_block_size
    read_ue(br)?; // log2_min_luma_transform_block_size_minus2
    read_ue(br)?; // log2_diff_max_min_luma_transform_block_size
    read_ue(br)?; // max_transform_hierarchy_depth_inter
    read_ue(br)?; // max_transform_hierarchy_depth_intra
    if br.read_bits(1)? != 0 && br.read_bits(1)? != 0 { video_sps::skip_hevc_scaling(br)?; }
    br.skip_bits(2)?; // amp_enabled, sao_enabled
    if br.read_bits(1)? == 1 {
        br.skip_bits(8)?; // pcm_sample_bit_depth
        read_ue(br)?;
        read_ue(br)?;
        br.skip_bits(1)?;
    }
    video_sps::skip_hevc_rps(br)?;
    if log2_max_poc_minus4 > 12 { return None; }
    if br.read_bits(1)? == 1 {
        let num_lt = read_ue(br)? as usize;
        if num_lt > 32 { return None; }
        for _ in 0..num_lt {
            br.skip_bits((log2_max_poc_minus4 as usize) + 4 + 1)?;
        }
    }
    br.skip_bits(2)?; // sps_temporal_mvp_enabled, strong_intra_smoothing_enabled
    video_sps::color(br)
}

pub(crate) fn extract_sps_from_hvcc(hvcc: &[u8]) -> Option<&[u8]> {
    if hvcc.len() < 23 || hvcc[0] != 1 { return None; }
    let arrays = hvcc[22] as usize;
    let mut at = 23;
    for _ in 0..arrays {
        if at + 3 > hvcc.len() { return None; }
        let nal_type = hvcc[at] & 0x3f;
        let count = u16::from_be_bytes([hvcc[at + 1], hvcc[at + 2]]) as usize;
        at += 3;
        for _ in 0..count {
            if at + 2 > hvcc.len() { return None; }
            let len = u16::from_be_bytes([hvcc[at], hvcc[at + 1]]) as usize;
            at += 2;
            if at + len > hvcc.len() { return None; }
            if nal_type == 33 { return Some(&hvcc[at..at + len]); }
            at += len;
        }
    }
    None
}

pub(crate) fn video_geometry(codec: MediaCodec, config: &[u8])
    -> Result<(u32,u32,Option<VideoColorInfo>),CoreError> {
    let (width,height,vui) = match codec {
        MediaCodec::H264 => video_sps::avc(config),
        MediaCodec::Hevc => extract_sps_from_hvcc(config).and_then(parse_hevc_sps_info)
            .map(|s| (s.width,s.height,s.vui_color)),
        _ => None,
    }.ok_or(CoreError::Unsupported)?;
    let color = vui.map(|(primaries,transfer,matrix,full_range)| VideoColorInfo {
        dynamic_range: crate::fmp4::dynamic_range_from_transfer(transfer),
        primaries,transfer,matrix,full_range,
        mastering_display: None, content_light_level: None,
        dolby_vision_config: None, dolby_vision_profile: None,
    });
    Ok((width,height,color))
}

fn build_hvcc(vps: &[u8], sps: &[u8], pps: &[u8]) -> Result<Vec<u8>, CoreError> {
    if [vps,sps,pps].iter().any(|n| n.len() < 2 || n.len() > u16::MAX as usize) {
        return Err(CoreError::Unsupported);
    }
    let info = parse_hevc_sps_info(sps).ok_or(CoreError::Unsupported)?;
    let mut out = Vec::with_capacity(38 + vps.len() + sps.len() + pps.len());
    out.push(1); // configurationVersion
    out.extend_from_slice(&info.ptl_bytes);
    out.extend_from_slice(&[0xf0,0x00,0xfc,0xfc | info.chroma_format_idc,
        0xf8 | info.bit_depth_luma_minus8,0xf8 | info.bit_depth_chroma_minus8,
        0,0,info.temporal | 3]);
    out.push(3);    // numOfArrays = 3 (VPS, SPS, PPS)
    for (nal_type, data) in [(32u8, vps), (33u8, sps), (34u8, pps)] {
        out.push(0x80 | (nal_type & 0x3f));
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&(data.len() as u16).to_be_bytes());
        out.extend_from_slice(data);
    }
    Ok(out)
}

// MPEG-TS carries timestamps, not explicit sample durations. B frames can
// have different rounding on the decode and presentation timelines. Use
// the neighbouring PTS for this small difference only. Never bridge a
// missing frame, a duplicate timestamp or a discontinuity.
fn align_video_durations(samples: &mut [ParsedSample]) {
    if samples.windows(2).all(|w| w[1].pts.checked_sub(w[0].pts) == Some(w[0].duration)) {
        return;
    }
    let mut order: Vec<usize> = (0..samples.len()).collect();
    order.sort_unstable_by_key(|&i| samples[i].pts);
    if order.windows(2).any(|w| samples[w[0]].pts == samples[w[1]].pts) {
        return;
    }
    // At 90 kHz, cap adjustments at 2 ms and a quarter frame.
    for pair in order.windows(2) {
        let (i, j) = (pair[0], pair[1]);
        let delta = samples[j].pts.saturating_sub(samples[i].pts);
        let duration = samples[i].duration;
        if duration > 0 && delta > 0 && delta.abs_diff(duration) <= (duration / 4).min(180) as u64 {
            samples[i].duration = delta;
        }
    }
}

fn parse_mpeg2_seq_header(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut i = 0usize;
    while i + 12 <= data.len() {
        if data[i] == 0x00 && data[i + 1] == 0x00 && data[i + 2] == 0x01 && data[i + 3] == 0xB3 {
            let width = ((u32::from(data[i + 4]) << 4) | (u32::from(data[i + 5]) >> 4)) & 0x0FFF;
            let height = (((u32::from(data[i + 5]) & 0x0F) << 8) | u32::from(data[i + 6])) & 0x0FFF;
            if width == 0 || height == 0 { return None; }
            let mut end = i + 12;
            while end + 3 < data.len() {
                if data[end] == 0x00 && data[end + 1] == 0x00 && data[end + 2] == 0x01
                    && data[end + 3] != 0xB5 {
                    break;
                }
                end += 1;
            }
            if end + 3 >= data.len() { end = data.len(); }
            return Some((width, height, data[i..end.min(i + 256)].to_vec()));
        }
        i += 1;
    }
    None
}

fn is_mpeg2_keyframe(data: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 6 <= data.len() {
        if data[i] == 0x00 && data[i + 1] == 0x00 && data[i + 2] == 0x01 {
            if data[i + 3] == 0xB3 { return true; }
            if data[i + 3] == 0x00 && ((data[i + 5] >> 3) & 0x07) == 1 { return true; }
        }
        i += 1;
    }
    false
}

fn build_mpeg2_video_track(
    track_id: u32,
    packets: &[PesPacket],
    fallback_init: Option<&MediaInitialization>,
) -> Result<DemuxedTrack, CoreError> {
    let mut payload = Vec::new();
    let mut raw_samples: Vec<(i64, i64, u64, u64, bool)> = Vec::new();
    let mut seq_info: Option<(u32, u32, Vec<u8>)> = None;

    for pes in packets {
        if pes.data.is_empty() { continue; }
        if seq_info.is_none() {
            seq_info = parse_mpeg2_seq_header(&pes.data);
        }
        let independent = is_mpeg2_keyframe(&pes.data);
        let start_offset = payload.len() as u64;
        payload.extend_from_slice(&pes.data);
        raw_samples.push((pes.dts, pes.pts, start_offset, pes.data.len() as u64, independent));
    }
    if fallback_init.is_none() {
        if let Some(first_idr) = raw_samples.iter().position(|s| s.4) {
            if first_idr > 0 { raw_samples.drain(..first_idr); }
        }
    }
    if raw_samples.is_empty() { return Err(CoreError::Unsupported); }
    let (width, height, config) = match seq_info {
        Some(info) => info,
        None => match fallback_init {
            Some(prev) if prev.codec == MediaCodec::Mpeg2 && !prev.configuration.is_empty() => {
                (prev.width, prev.height, prev.configuration.clone())
            }
            _ => return Err(CoreError::Unsupported),
        },
    };
    let config_digest = Sha256::digest(&config).to_vec();
    let mut samples = Vec::with_capacity(raw_samples.len());
    for (idx, &(dts, pts, off, len, independent)) in raw_samples.iter().enumerate() {
        let dur = raw_samples.get(idx + 1)
            .map(|next| (next.0 - dts).clamp(1500, 9000))
            .unwrap_or(3000);
        let slice = &payload[off as usize..(off + len) as usize];
        samples.push(ParsedSample {
            ordinal: idx as u32, fragment: 0, run: 1, offset: off, length: len,
            dts, pts, duration: dur, flags: 0, independent,
            digest: Sha256::digest(slice).to_vec(),
        });
    }
    align_video_durations(&mut samples);
    let earliest_pts = samples.iter().map(|s| s.pts).min().unwrap_or(0);
    let init = MediaInitialization {
        track_id, kind: MediaKind::Video, codec: MediaCodec::Mpeg2, timescale: TS_TIMESCALE,
        digest: config_digest.clone(), configuration_digest: config_digest, configuration: config,
        width, height, sample_rate: 0, channels: 0, nal_length_bytes: 0,
        default_duration: samples[0].duration as u32, default_size: 0, default_flags: 0,
        color_info: None,
    };
    Ok(DemuxedTrack {
        init, payload: payload.into_boxed_slice(), samples,
        anchor: RationalTime { ticks: earliest_pts, scale: TS_TIMESCALE, epoch: 0 },
    })
}

fn build_video_track(
    track_id: u32,
    codec: MediaCodec,
    packets: &[PesPacket],
    fallback_init: Option<&MediaInitialization>,
) -> Result<DemuxedTrack, CoreError> {
    if codec == MediaCodec::Mpeg2 {
        return build_mpeg2_video_track(track_id, packets, fallback_init);
    }
    let mut hdr = crate::video_color::StaticHdr::default();
    let mut vps: Option<Vec<u8>> = None;
    let mut sps: Option<Vec<u8>> = None;
    let mut pps: Option<Vec<u8>> = None;

    let mut payload = Vec::new();
    let mut raw_samples: Vec<(i64, i64, u64, u64, bool)> = Vec::new();

    for pes in packets {
        let nals = split_annex_b_nals(&pes.data);
        if nals.is_empty() { continue; }
        let start_offset = payload.len() as u64;
        let mut has_vcl = false;
        let mut is_idr = false;

        for nal in nals {
            if nal.is_empty() { continue; }
            match codec {
                MediaCodec::H264 => {
                    let kind = nal[0] & 0x1f;
                    if kind == 6 { hdr.sei(&nal[1..]); }
                    if kind == 7 && sps.is_none() { sps = Some(nal.to_vec()); }
                    if kind == 8 && pps.is_none() { pps = Some(nal.to_vec()); }
                    if (1..=5).contains(&kind) { has_vcl = true; }
                    if kind == 5 { is_idr = true; }
                    // Omit AUD (9), End of Seq (10), End of Stream (11), Filler (12); keep VCL + parameter sets.
                    if matches!(kind, 9 | 10 | 11 | 12) { continue; }
                }
                MediaCodec::Hevc => {
                    let kind = (nal[0] >> 1) & 0x3f;
                    if matches!(kind, 39 | 40) && nal.len() > 2 { hdr.sei(&nal[2..]); }
                    if kind == 32 && vps.is_none() { vps = Some(nal.to_vec()); }
                    if kind == 33 && sps.is_none() { sps = Some(nal.to_vec()); }
                    if kind == 34 && pps.is_none() { pps = Some(nal.to_vec()); }
                    if kind <= 31 { has_vcl = true; }
                    if (16..=21).contains(&kind) { is_idr = true; }
                    if matches!(kind, 35 | 36 | 37 | 38) { continue; } // Omit HEVC AUD/EOS/EOB/Filler
                }
                MediaCodec::Mpeg2 | MediaCodec::Aac | MediaCodec::Mp2 | MediaCodec::Mp3 | MediaCodec::Ac3 | MediaCodec::Eac3 | MediaCodec::Opus | MediaCodec::Flac | MediaCodec::Pcm | MediaCodec::Dts | MediaCodec::Av1 | MediaCodec::Vp9 => {
                    return Err(CoreError::Unsupported);
                }
            }
            payload.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            payload.extend_from_slice(nal);
        }

        let end_offset = payload.len() as u64;
        if has_vcl && end_offset > start_offset {
            raw_samples.push((pes.dts, pes.pts, start_offset, end_offset - start_offset, is_idr));
        } else {
            payload.truncate(start_offset as usize);
        }
    }

    if fallback_init.is_none() {
        if let Some(first_idr) = raw_samples.iter().position(|s| s.4) {
            if first_idr > 0 {
                raw_samples.drain(..first_idr);
            }
        }
    }
    if raw_samples.is_empty() { return Err(CoreError::Unsupported); }
    let configuration = match codec {
        MediaCodec::H264 => {
            if let (Some(s), Some(p)) = (sps.as_deref(), pps.as_deref()) {
                build_avcc(s, p)?
            } else if let Some(prev) = fallback_init.filter(|p| p.codec == codec && sps.is_none() && pps.is_none() && vps.is_none()) {
                prev.configuration.clone()
            } else {
                return Err(CoreError::Unsupported);
            }
        }
        MediaCodec::Hevc => {
            if let (Some(v), Some(s), Some(p)) = (vps.as_deref(), sps.as_deref(), pps.as_deref()) {
                build_hvcc(v, s, p)?
            } else if let Some(prev) = fallback_init.filter(|p| p.codec == codec && sps.is_none() && pps.is_none() && vps.is_none()) {
                prev.configuration.clone()
            } else {
                return Err(CoreError::Unsupported);
            }
        }
        MediaCodec::Mpeg2 | MediaCodec::Aac | MediaCodec::Mp2 | MediaCodec::Mp3 | MediaCodec::Ac3 | MediaCodec::Eac3 | MediaCodec::Opus | MediaCodec::Flac | MediaCodec::Pcm | MediaCodec::Dts | MediaCodec::Av1 | MediaCodec::Vp9 => {
            return Err(CoreError::Unsupported);
        }
    };

    let default_dur = if raw_samples.len() >= 2 {
        let diff = raw_samples[1].0 - raw_samples[0].0;
        if diff > 0 { diff } else { 3000 }
    } else {
        3000
    };

    let mut samples = Vec::with_capacity(raw_samples.len());
    for (idx, &(dts, pts, off, len, independent)) in raw_samples.iter().enumerate() {
        let duration = if idx + 1 < raw_samples.len() {
            let d = raw_samples[idx + 1].0 - dts;
            if d > 0 { d } else { default_dur }
        } else {
            default_dur
        };
        let digest = Sha256::digest(&payload[off as usize..(off + len) as usize]).to_vec();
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

    align_video_durations(&mut samples);
    let earliest_pts = samples.iter().map(|s| s.pts).min().ok_or(CoreError::Unsupported)?;
    let config_digest = Sha256::digest(&configuration).to_vec();
    let (width,height,mut color_info) = video_geometry(codec, &configuration)?;
    let mut init_digest = config_digest.clone();
    if let Some(color) = color_info.as_mut() {
        let prior = fallback_init.filter(|p| p.configuration_digest == config_digest)
            .and_then(|p| p.color_info.as_ref());
        hdr.apply(color, prior);
        if color.mastering_display.is_some() || color.content_light_level.is_some() {
            let mut hash = Sha256::new();
            hash.update(&config_digest);
            if let Some(data) = &color.mastering_display { hash.update(data); }
            if let Some(data) = &color.content_light_level { hash.update(data); }
            init_digest = hash.finalize().to_vec();
        }
    }
    let init = MediaInitialization {
        track_id,
        kind: MediaKind::Video,
        codec,
        timescale: TS_TIMESCALE,
        digest: init_digest,
        configuration_digest: config_digest,
        configuration,
        width, height,
        sample_rate: 0,
        channels: 0,
        nal_length_bytes: 4,
        default_duration: default_dur as u32,
        default_size: 0,
        default_flags: 0,
        color_info,
    };

    Ok(DemuxedTrack {
        init,
        payload: payload.into_boxed_slice(),
        samples,
        anchor: RationalTime { ticks: earliest_pts, scale: TS_TIMESCALE, epoch: 0 },
    })
}

fn audio_header(h: &[u8]) -> Option<(TsAudioFormat, usize)> {
    if h.len() < 7 { return None; }
    if h[0] == 0xff && h[1] & 0xf6 == 0xf0 && (h[2] >> 2) & 15 < 13 {
        let len = ((h[3] as usize & 3) << 11) | ((h[4] as usize) << 3) | (h[5] >> 5) as usize;
        let header = if h[1] & 1 == 0 { 9 } else { 7 };
        return (len > header).then_some((TsAudioFormat::AdtsAac, len));
    }
    if h[0] == 0x56 && h[1] & 0xe0 == 0xe0 {
        let len = ((h[1] as usize & 31) << 8) | h[2] as usize;
        return (len > 0).then_some((TsAudioFormat::LatmAac, len + 3));
    }
    if h.starts_with(&[0x0b, 0x77]) {
        if h[5] >> 3 > 10 {
            return parse_eac3_frame_header(h).map(|v| (TsAudioFormat::Eac3, v.2));
        }
        return parse_ac3_frame_header(h).map(|v| (TsAudioFormat::Ac3, v.2));
    }
    parse_mp3_frame_header(h).map(|v| (TsAudioFormat::Mp3, v.2))
}

pub(crate) fn audio_signature(data: &[u8]) -> bool {
    audio_header(data).is_some_and(|(_, length)| length <= data.len())
}

// Parse RFC 8216 section 3.4 packed audio (ID3v2 timestamp + raw ADTS/AC-3/E-AC-3/MP3/LATM).
pub(crate) fn demux_packed_audio(bytes: &[u8]) -> Result<DemuxedTrack, CoreError> {
    const OWNER: &[u8] = b"com.apple.streaming.transportStreamTimestamp\0";
    let mut pos = 0usize;
    let mut pts: i64 = 0;
    while bytes.get(pos..pos + 10).is_some_and(|h| &h[..3] == b"ID3") {
        let h = &bytes[pos..pos + 10];
        if h[6..10].iter().any(|&b| b & 0x80 != 0) { return Err(CoreError::Unsupported); }
        let tag_size = ((h[6] as usize) << 21) | ((h[7] as usize) << 14)
            | ((h[8] as usize) << 7) | (h[9] as usize);
        let body_start = pos + 10;
        let body_end = body_start.checked_add(tag_size).ok_or(CoreError::Extent)?;
        if body_end > bytes.len() { return Err(CoreError::Extent); }
        let mut cursor = body_start;
        let ver = h[3];
        while cursor + 10 <= body_end && bytes[cursor] != 0 {
            let frame_id = &bytes[cursor..cursor + 4];
            let frame_size = if ver >= 4 {
                if bytes[cursor + 4..cursor + 8].iter().any(|&b| b & 0x80 != 0) { break; }
                ((bytes[cursor + 4] as usize) << 21) | ((bytes[cursor + 5] as usize) << 14)
                    | ((bytes[cursor + 6] as usize) << 7) | (bytes[cursor + 7] as usize)
            } else {
                u32::from_be_bytes([bytes[cursor + 4], bytes[cursor + 5], bytes[cursor + 6], bytes[cursor + 7]]) as usize
            };
            let data_start = cursor + 10;
            let Some(data_end) = data_start.checked_add(frame_size) else { break; };
            if data_end > body_end { break; }
            if frame_id == b"PRIV" {
                let frame = &bytes[data_start..data_end];
                if let Some(ts_bytes) = frame.strip_prefix(OWNER) {
                    if ts_bytes.len() == 8 {
                        let raw = u64::from_be_bytes(ts_bytes.try_into().unwrap());
                        pts = (raw & ((1u64 << 33) - 1)) as i64;
                    }
                }
            }
            cursor = data_end;
        }
        pos = body_end;
    }
    let rest = bytes.get(pos..).ok_or(CoreError::Unsupported)?;
    let (format, _) = audio_header(rest).ok_or(CoreError::Unsupported)?;
    let packet = PesPacket { pts, dts: pts, data: std::sync::Arc::from(rest) };
    let mut latm = None;
    build_audio_track(1, format, &[packet], &mut latm)
}

pub(crate) struct AudioStreamTail {
    residual: Vec<u8>,
    next_pts: i64,
    format: Option<TsAudioFormat>,
    latm: Option<LatmConfig>,
}

impl AudioStreamTail {
    pub(crate) fn retained_bytes(&self) -> usize {
        self.residual.capacity()
    }
}

// Demux a bounded chunk of an infinite live HTTP elementary audio stream (ADTS AAC, MP3, AC-3, E-AC-3, LATM),
// preserving partial trailing frames and monotonic 90 kHz timestamps across windows.
pub(crate) fn demux_audio_window(
    bytes: &[u8],
    prior: Option<&AudioStreamTail>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(Option<DemuxedTs>, AudioStreamTail), CoreError> {
    if cancelled() { return Err(CoreError::Revoked); }
    let mut combined = Vec::new();
    let buf: &[u8] = if let Some(prev) = prior.filter(|p| !p.residual.is_empty()) {
        combined.try_reserve_exact(prev.residual.len().checked_add(bytes.len()).ok_or(CoreError::Overflow)?)
            .map_err(|_| CoreError::Allocation)?;
        combined.extend_from_slice(&prev.residual);
        combined.extend_from_slice(bytes);
        &combined
    } else {
        bytes
    };
    let mut pos = 0usize;
    let mut start_pts = prior.map_or(0, |p| p.next_pts);
    let mut format = prior.and_then(|p| p.format);
    let mut latm = prior.and_then(|p| p.latm.clone());

    // Skip any leading ID3v2 tags on the first window (or between tracks in radio streams).
    while buf.get(pos..pos + 10).is_some_and(|h| &h[..3] == b"ID3") {
        let h = &buf[pos..pos + 10];
        if h[6..10].iter().any(|&b| b & 0x80 != 0) { break; }
        let tag_size = ((h[6] as usize) << 21) | ((h[7] as usize) << 14)
            | ((h[8] as usize) << 7) | (h[9] as usize);
        let Some(body_end) = pos.checked_add(10).and_then(|s| s.checked_add(tag_size)) else { break; };
        if body_end > buf.len() {
            return Ok((None, AudioStreamTail { residual: buf[pos..].to_vec(), next_pts: start_pts, format, latm }));
        }
        pos = body_end;
    }

    // Locate the first syncframe if we don't start cleanly on one.
    let mut synced = false;
    let scan_limit = buf.len().min(pos.saturating_add(8192));
    while pos < scan_limit {
        if cancelled() { return Err(CoreError::Revoked); }
        if let Some((fmt, flen)) = audio_header(&buf[pos..]) {
            if format.is_none_or(|f| f == fmt) && flen > 0 {
                format = Some(fmt);
                synced = true;
                break;
            }
        }
        pos += 1;
    }
    let Some(fmt) = format.filter(|_| synced) else {
        let keep_from = buf.len().saturating_sub(16);
        return Ok((None, AudioStreamTail { residual: buf[keep_from..].to_vec(), next_pts: start_pts, format, latm }));
    };

    let frames_start = pos;
    let mut consumed_end = pos;
    let mut frame_count = 0usize;
    while pos < buf.len() {
        if cancelled() { return Err(CoreError::Revoked); }
        let Some((f, flen)) = audio_header(&buf[pos..]) else {
            break;
        };
        if f != fmt || flen == 0 { break; }
        if pos + flen > buf.len() { break; }
        pos += flen;
        consumed_end = pos;
        frame_count += 1;
    }

    let residual = buf[consumed_end..].to_vec();
    if frame_count == 0 {
        return Ok((None, AudioStreamTail { residual, next_pts: start_pts, format: Some(fmt), latm }));
    }

    let packet = PesPacket { pts: start_pts, dts: start_pts, data: std::sync::Arc::from(&buf[frames_start..consumed_end]) };
    let track = build_audio_track(1, fmt, &[packet], &mut latm)?;
    if let Some(last) = track.samples.last() {
        start_pts = last.pts.checked_add(last.duration).ok_or(CoreError::Overflow)?;
    }
    Ok((
        Some(DemuxedTs { video: None, audio: Some(track) }),
        AudioStreamTail { residual, next_pts: start_pts, format: Some(fmt), latm },
    ))
}

// Override misleading signalling only with two complete, consecutive syncframes.
fn confirmed_audio(data: &[u8]) -> Option<TsAudioFormat> {
    let (codec, len) = audio_header(data)?;
    let rest = data.get(len..)?;
    let (second, n) = audio_header(rest)?;
    (codec == second && n <= rest.len()).then_some(codec)
}

fn build_audio_track(track_id: u32, format: TsAudioFormat, packets: &[PesPacket],
    latm: &mut Option<LatmConfig>) -> Result<DemuxedTrack, CoreError> {
    if format != TsAudioFormat::LatmAac { *latm = None; }
    match format {
        TsAudioFormat::AdtsAac => build_aac_audio_track(track_id, packets),
        TsAudioFormat::LatmAac => build_latm_audio_track(track_id, packets, latm),
        TsAudioFormat::Mp3 => build_mp3_audio_track(track_id, packets),
        TsAudioFormat::Ac3 => build_ac3_audio_track(track_id, packets),
        TsAudioFormat::Eac3 => build_eac3_audio_track(track_id, packets),
        TsAudioFormat::Opus => build_opus_audio_track(track_id, packets),
        TsAudioFormat::Pcm => build_hdmv_lpcm_audio_track(track_id, packets),
        TsAudioFormat::Dts => build_dts_audio_track(track_id, packets),
    }
}

/// MPEG-TS HDMV/Blu-ray LPCM (stream_type 0x80) demuxer.
/// Each PES payload starts with a 4-byte HDMV LPCM header followed by big-endian signed PCM.
fn build_hdmv_lpcm_audio_track(track_id: u32, packets: &[PesPacket]) -> Result<DemuxedTrack, CoreError> {
    let mut payload = Vec::new();
    let mut samples = Vec::new();
    let mut sample_rate: u32 = 0;
    let mut channels: u32 = 0;
    let mut bits_per_sample: u8 = 16;

    for pes in packets {
        let data = &pes.data;
        if data.len() <= 4 { continue; }
        let pcm_len = usize::from(u16::from_be_bytes([data[0], data[1]]));
        let ch_cfg = data[2] >> 4;
        let sr_cfg = data[2] & 0x0f;
        let bits_cfg = data[3] >> 6;
        let ch: u32 = match ch_cfg {
            1 => 1, 3 => 2, 4 | 5 => 3, 6 | 7 => 4, 8 => 5, 9 => 6, 10 => 7, 11 => 8,
            _ => continue,
        };
        let sr: u32 = match sr_cfg {
            1 => 48_000, 4 => 96_000, 5 => 192_000,
            _ => continue,
        };
        let bits: u8 = match bits_cfg {
            1 => 16, 2 => 20, 3 => 24,
            _ => continue,
        };
        let raw_end = (4 + pcm_len).min(data.len());
        if raw_end <= 4 { continue; }
        let raw = &data[4..raw_end];
        let bytes_per_sample = if bits == 16 { 2usize } else { 3usize };
        let frame_bytes = bytes_per_sample * ch as usize;
        if frame_bytes == 0 || raw.len() < frame_bytes { continue; }
        let usable = (raw.len() / frame_bytes) * frame_bytes;
        let raw = &raw[..usable];
        let frame_count = (usable / frame_bytes) as i64;
        if sample_rate == 0 {
            sample_rate = sr;
            channels = ch;
            bits_per_sample = if bits == 20 { 24 } else { bits };
        }
        let dur_90k = (frame_count * i64::from(TS_TIMESCALE) + i64::from(sr) / 2) / i64::from(sr);
        let off = payload.len() as u64;
        payload.extend_from_slice(raw);
        samples.push(ParsedSample {
            ordinal: samples.len() as u32,
            fragment: 0,
            run: 1,
            offset: off,
            length: raw.len() as u64,
            dts: pes.pts,
            pts: pes.pts,
            duration: dur_90k.max(1),
            flags: 0,
            independent: true,
            digest: Sha256::digest(raw).to_vec(),
        });
    }
    if samples.is_empty() || sample_rate == 0 || channels == 0 { return Err(CoreError::Unsupported); }
    let config = vec![bits_per_sample, 1, 0, 1];
    let config_digest = Sha256::digest(&config).to_vec();
    let earliest_pts = samples[0].pts;
    let init = MediaInitialization {
        track_id,
        kind: MediaKind::Audio,
        codec: MediaCodec::Pcm,
        timescale: TS_TIMESCALE,
        digest: config_digest.clone(),
        configuration_digest: config_digest,
        configuration: config,
        width: 0,
        height: 0,
        sample_rate,
        channels,
        nal_length_bytes: 0,
        default_duration: samples[0].duration as u32,
        default_size: 0,
        default_flags: 0,
        color_info: None,
    };
    Ok(DemuxedTrack {
        init,
        payload: payload.into_boxed_slice(),
        samples,
        anchor: RationalTime { ticks: earliest_pts, scale: TS_TIMESCALE, epoch: 0 },
    })
}

/// Parses a 16-bit big-endian DTS core frame header (syncword 0x7FFE8001).
/// Returns `(sample_rate, channels, frame_bytes, samples_per_frame)`.
pub(crate) fn parse_dts_frame_header(data: &[u8]) -> Option<(u32, u32, usize, i64)> {
    if data.len() < 12 { return None; }
    if data[0] != 0x7f || data[1] != 0xfe || data[2] != 0x80 || data[3] != 0x01 { return None; }
    // Bit layout after 32-bit syncword (ETSI TS 102 114):
    // [32] FTYPE(1), [33..37] SHORT(5), [38] CPF(1), [39..45] NBLKS(7),
    // [46..59] FSIZE(14), [60..65] AMODE(6), [66..69] SFREQ(4), [70..74] RATE(5),
    // ..., [85..86] LFF(2)
    let nblks = (((u32::from(data[4]) & 0x01) << 6) | (u32::from(data[5]) >> 2)) + 1;
    let fsize = (((u32::from(data[5]) & 0x03) << 12)
        | (u32::from(data[6]) << 4)
        | (u32::from(data[7]) >> 4)) as usize + 1;
    let amode = ((u32::from(data[7]) & 0x0f) << 2) | (u32::from(data[8]) >> 6);
    let sfreq_idx = (u32::from(data[8]) >> 2) & 0x0f;
    let lff = (data[10] >> 1) & 0x03;
    const DTS_RATES: [u32; 16] = [
        0, 8000, 16000, 32000, 0, 0, 11025, 22050, 44100, 0, 0, 12000, 24000, 48000, 0, 0,
    ];
    let sr = *DTS_RATES.get(sfreq_idx as usize)?;
    if sr == 0 || fsize < 96 || fsize > 16384 || nblks < 6 { return None; }
    let base_ch: u32 = match amode {
        0 => 1,
        1..=4 => 2,
        5 | 6 => 3,
        7 | 8 => 4,
        9 => 5,
        10..=12 => 6,
        13 => 7,
        14 | 15 => 8,
        _ => 2,
    };
    let channels = (base_ch + u32::from(lff == 1 || lff == 2)).min(8);
    let spf = i64::from(nblks) * 32;
    Some((sr, channels, fsize, spf))
}

/// MPEG-TS DTS / DTS-HD core demuxer.
fn build_dts_audio_track(track_id: u32, packets: &[PesPacket]) -> Result<DemuxedTrack, CoreError> {
    let mut payload = Vec::new();
    let mut samples = Vec::new();
    let mut sample_rate: u32 = 0;
    let mut channels: u32 = 0;

    for pes in packets {
        let data = &pes.data;
        let mut pos = 0usize;
        let mut pts = pes.pts;
        while pos + 12 <= data.len() {
            if let Some((sr, ch, fsize, spf)) = parse_dts_frame_header(&data[pos..]) {
                if pos + fsize <= data.len() {
                    if sample_rate == 0 {
                        sample_rate = sr;
                        channels = ch;
                    }
                    let frame = &data[pos..pos + fsize];
                    let dur_90k = (spf * i64::from(TS_TIMESCALE) + i64::from(sr) / 2) / i64::from(sr);
                    let off = payload.len() as u64;
                    payload.extend_from_slice(frame);
                    samples.push(ParsedSample {
                        ordinal: samples.len() as u32,
                        fragment: 0,
                        run: 1,
                        offset: off,
                        length: frame.len() as u64,
                        dts: pts,
                        pts,
                        duration: dur_90k,
                        flags: 0,
                        independent: true,
                        digest: Sha256::digest(frame).to_vec(),
                    });
                    pts = pts.saturating_add(dur_90k);
                    pos += fsize;
                    continue;
                }
            }
            pos += 1;
        }
    }
    if samples.is_empty() || sample_rate == 0 || channels == 0 { return Err(CoreError::Unsupported); }
    let mut config = b"dtsc".to_vec();
    config.extend_from_slice(&sample_rate.to_be_bytes());
    config.extend_from_slice(&channels.to_be_bytes());
    let config_digest = Sha256::digest(&config).to_vec();
    let earliest_pts = samples[0].pts;
    let init = MediaInitialization {
        track_id,
        kind: MediaKind::Audio,
        codec: MediaCodec::Dts,
        timescale: TS_TIMESCALE,
        digest: config_digest.clone(),
        configuration_digest: config_digest,
        configuration: config,
        width: 0,
        height: 0,
        sample_rate,
        channels,
        nal_length_bytes: 0,
        default_duration: samples[0].duration as u32,
        default_size: 0,
        default_flags: 0,
        color_info: None,
    };
    Ok(DemuxedTrack {
        init,
        payload: payload.into_boxed_slice(),
        samples,
        anchor: RationalTime { ticks: earliest_pts, scale: TS_TIMESCALE, epoch: 0 },
    })
}

fn opus_packet_samples_48k(packet: &[u8]) -> Option<i64> {
    let toc = *packet.first()?;
    let frame = match toc >> 3 {
        0..=11 => [480, 960, 1920, 2880][usize::from((toc >> 3) & 3)],
        12..=15 => if toc & 8 == 0 { 480 } else { 960 },
        _ => 120 << ((toc >> 3) & 3),
    };
    let count = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => i64::from(packet.get(1)? & 63),
    };
    let samples = frame * count;
    (1..=5760).contains(&samples).then_some(samples)
}

/// MPEG-TS Opus (ETSI TS 103 420 / Opus-in-TS AU header 0x7FE) demuxer.
fn build_opus_audio_track(track_id: u32, packets: &[PesPacket]) -> Result<DemuxedTrack, CoreError> {
    let mut payload = Vec::new();
    let mut samples = Vec::new();
    let mut channels: u32 = 0;

    for pes in packets {
        let data = &pes.data;
        let mut pos = 0usize;
        let mut pts = pes.pts;
        while pos + 2 <= data.len() {
            // 11-bit Opus AU syncword 0x7FE: 0111 1111 111x xxxx
            if data[pos] != 0x7f || (data[pos + 1] & 0xe0) != 0xe0 {
                pos += 1;
                continue;
            }
            let flags = data[pos + 1];
            let has_start_trim = (flags & 0x10) != 0;
            let has_end_trim = (flags & 0x08) != 0;
            let has_control = (flags & 0x04) != 0;
            pos += 2;
            let mut au_len = 0usize;
            while pos < data.len() {
                let b = data[pos];
                pos += 1;
                au_len = au_len.saturating_add(b as usize);
                if b != 0xff { break; }
            }
            if has_start_trim { pos = pos.saturating_add(2); }
            if has_end_trim { pos = pos.saturating_add(2); }
            if has_control && pos < data.len() {
                let mut ctrl_len = 0usize;
                while pos < data.len() {
                    let b = data[pos];
                    pos += 1;
                    ctrl_len = ctrl_len.saturating_add(b as usize);
                    if b != 0xff { break; }
                }
                pos = pos.saturating_add(ctrl_len);
            }
            if au_len == 0 || pos + au_len > data.len() { break; }
            let raw = &data[pos..pos + au_len];
            pos += au_len;
            let Some(spf_48k) = opus_packet_samples_48k(raw) else { continue; };
            if channels == 0 {
                channels = if (raw[0] & 0x04) != 0 { 2 } else { 1 };
            }
            let dur_90k = (spf_48k * i64::from(TS_TIMESCALE) + 24_000) / 48_000;
            let off = payload.len() as u64;
            payload.extend_from_slice(raw);
            samples.push(ParsedSample {
                ordinal: samples.len() as u32,
                fragment: 0,
                run: 1,
                offset: off,
                length: raw.len() as u64,
                dts: pts,
                pts,
                duration: dur_90k,
                flags: 0,
                independent: true,
                digest: Sha256::digest(raw).to_vec(),
            });
            pts = pts.saturating_add(dur_90k);
        }
    }

    if samples.is_empty() || channels == 0 { return Err(CoreError::Unsupported); }
    // Standard 19-byte OpusHead (RFC 7845): "OpusHead", version=1, channels, pre-skip=312, 48kHz, gain=0, mapping=0.
    let mut head = Vec::with_capacity(19);
    head.extend_from_slice(b"OpusHead");
    head.push(1);
    head.push(channels as u8);
    head.extend_from_slice(&312u16.to_le_bytes());
    head.extend_from_slice(&48_000u32.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes());
    head.push(0);
    let config_digest = Sha256::digest(&head).to_vec();
    let earliest_pts = samples[0].pts;
    let init = MediaInitialization {
        track_id,
        kind: MediaKind::Audio,
        codec: MediaCodec::Opus,
        timescale: TS_TIMESCALE,
        digest: config_digest.clone(),
        configuration_digest: config_digest,
        configuration: head,
        width: 0,
        height: 0,
        sample_rate: 48_000,
        channels,
        nal_length_bytes: 0,
        default_duration: samples[0].duration as u32,
        default_size: 0,
        default_flags: 0,
        color_info: None,
    };
    Ok(DemuxedTrack {
        init,
        payload: payload.into_boxed_slice(),
        samples,
        anchor: RationalTime { ticks: earliest_pts, scale: TS_TIMESCALE, epoch: 0 },
    })
}

fn build_aac_audio_track(track_id: u32, packets: &[PesPacket]) -> Result<DemuxedTrack, CoreError> {
    let mut payload = Vec::new();
    let mut samples = Vec::new();
    let mut sample_rate: u32 = 0;
    let mut channels: u32 = 0;
    let mut asc: Option<Vec<u8>> = None;

    for pes in packets {
        let data = &pes.data;
        let mut pos = 0;
        let mut frame_index = 0i64;
        while pos + 7 <= data.len() {
            if data[pos] != 0xff || (data[pos + 1] & 0xf0) != 0xf0 {
                pos += 1;
                continue;
            }
            let protection_absent = (data[pos + 1] & 0x01) != 0;
            let header_len = if protection_absent { 7 } else { 9 };
            let profile = ((data[pos + 2] >> 6) & 0x03) + 1; // AAC-LC = 2
            let sr_idx = ((data[pos + 2] >> 2) & 0x0f) as usize;
            let ch = (((data[pos + 2] & 0x01) << 2) | ((data[pos + 3] >> 6) & 0x03)) as u32;
            let frame_len = ((((data[pos + 3] & 0x03) as usize) << 11)
                | ((data[pos + 4] as usize) << 3)
                | (((data[pos + 5] >> 5) & 0x07) as usize)) as usize;
            if frame_len <= header_len || pos + frame_len > data.len() {
                break;
            }
            let sr = *ADTS_SAMPLE_RATES.get(sr_idx).ok_or(CoreError::Unsupported)?;
            if ch == 0 { return Err(CoreError::Unsupported); }
            if asc.is_none() {
                sample_rate = sr;
                channels = if ch == 7 { 8 } else { ch };
                let b0 = ((profile & 0x1f) << 3) | ((sr_idx as u8 >> 1) & 0x07);
                let b1 = ((sr_idx as u8 & 0x01) << 7) | (((ch as u8) & 0x0f) << 3);
                asc = Some(vec![b0, b1]);
            }
            let raw = &data[pos + header_len..pos + frame_len];
            let off = payload.len() as u64;
            payload.extend_from_slice(raw);
            let dur_90k = ((1024i64 * i64::from(TS_TIMESCALE)) + i64::from(sr) / 2) / i64::from(sr);
            let pts = pes.pts + frame_index * dur_90k;
            samples.push(ParsedSample {
                ordinal: samples.len() as u32,
                fragment: 0,
                run: 1,
                offset: off,
                length: raw.len() as u64,
                dts: pts,
                pts,
                duration: dur_90k,
                flags: 0,
                independent: true,
                digest: Sha256::digest(raw).to_vec(),
            });
            frame_index += 1;
            pos += frame_len;
        }
    }

    let configuration = asc.ok_or(CoreError::Unsupported)?;
    if samples.is_empty() { return Err(CoreError::Unsupported); }
    let config_digest = Sha256::digest(&configuration).to_vec();
    let earliest_pts = samples[0].pts;
    let init = MediaInitialization {
        track_id,
        kind: MediaKind::Audio,
        codec: MediaCodec::Aac,
        timescale: TS_TIMESCALE,
        digest: config_digest.clone(),
        configuration_digest: config_digest,
        configuration,
        width: 0,
        height: 0,
        sample_rate,
        channels,
        nal_length_bytes: 0,
        default_duration: samples[0].duration as u32,
        default_size: 0,
        default_flags: 0,
        color_info: None,
    };

    Ok(DemuxedTrack {
        init,
        payload: payload.into_boxed_slice(),
        samples,
        anchor: RationalTime { ticks: earliest_pts, scale: TS_TIMESCALE, epoch: 0 },
    })
}

fn parse_mp3_frame_header(h: &[u8]) -> Option<(u32, u32, usize, i64, u8)> {
    if h.len() < 4 || h[0] != 0xff || (h[1] & 0xe0) != 0xe0 { return None; }
    let ver = (h[1] >> 3) & 0x03;   // 3=MPEG1, 2=MPEG2, 0=MPEG2.5
    let layer = (h[1] >> 1) & 0x03; // 1=Layer3 (MP3), 2=Layer2 (MP2)
    let br_idx = ((h[2] >> 4) & 0x0f) as usize;
    let sr_idx = ((h[2] >> 2) & 0x03) as usize;
    let pad = ((h[2] >> 1) & 0x01) as usize;
    let ch_mode = (h[3] >> 6) & 0x03;
    if ver == 1 || layer == 0 || layer == 3 || br_idx == 0 || br_idx == 15 || sr_idx == 3 {
        return None;
    }
    let sr = match ver {
        3 => [44100u32, 48000, 32000][sr_idx],
        2 => [22050u32, 24000, 16000][sr_idx],
        0 => [11025u32, 12000, 8000][sr_idx],
        _ => return None,
    };
    let kbps: usize = match (ver == 3, layer) {
        (true, 1) => [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320][br_idx],
        (true, 2) => [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384][br_idx],
        (false, _) => [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160][br_idx],
        _ => return None,
    };
    let samples_per_frame: i64 = if ver == 3 || layer == 2 { 1152 } else { 576 };
    let coeff = if samples_per_frame == 1152 { 144 } else { 72 };
    let frame_len = (coeff * kbps * 1000) / (sr as usize) + pad;
    if frame_len < 4 { return None; }
    let channels = if ch_mode == 3 { 1 } else { 2 };
    Some((sr, channels, frame_len, samples_per_frame, layer))
}

fn build_mp3_audio_track(track_id: u32, packets: &[PesPacket]) -> Result<DemuxedTrack, CoreError> {
    let mut payload = Vec::new();
    let mut samples = Vec::new();
    let mut sample_rate = 0u32;
    let mut channels = 0u32;
    let mut is_mp2 = false;

    for pes in packets {
        let data = &pes.data;
        let mut pos = 0;
        let mut frame_index = 0i64;
        while pos + 4 <= data.len() {
            let Some((sr, ch, frame_len, spf, layer)) = parse_mp3_frame_header(&data[pos..]) else {
                pos += 1;
                continue;
            };
            if pos + frame_len > data.len() { break; }
            if sample_rate == 0 {
                sample_rate = sr;
                channels = ch;
                is_mp2 = layer == 2;
            }
            let frame = &data[pos..pos + frame_len];
            let off = payload.len() as u64;
            payload.extend_from_slice(frame);
            let dur_90k = (spf * i64::from(TS_TIMESCALE) + i64::from(sr) / 2) / i64::from(sr);
            let pts = pes.pts + frame_index * dur_90k;
            samples.push(ParsedSample {
                ordinal: samples.len() as u32,
                fragment: 0,
                run: 1,
                offset: off,
                length: frame.len() as u64,
                dts: pts,
                pts,
                duration: dur_90k,
                flags: 0,
                independent: true,
                digest: Sha256::digest(frame).to_vec(),
            });
            frame_index += 1;
            pos += frame_len;
        }
    }

    if samples.is_empty() || sample_rate == 0 { return Err(CoreError::Unsupported); }
    let mut config = if is_mp2 { b"mp2 ".to_vec() } else { b"mp3 ".to_vec() };
    config.extend_from_slice(&sample_rate.to_be_bytes());
    config.extend_from_slice(&channels.to_be_bytes());
    let config_digest = Sha256::digest(&config).to_vec();
    let earliest_pts = samples[0].pts;
    let init = MediaInitialization {
        track_id,
        kind: MediaKind::Audio,
        codec: if is_mp2 { MediaCodec::Mp2 } else { MediaCodec::Mp3 },
        timescale: TS_TIMESCALE,
        digest: config_digest.clone(),
        configuration_digest: config_digest,
        configuration: config,
        width: 0,
        height: 0,
        sample_rate,
        channels,
        nal_length_bytes: 0,
        default_duration: samples[0].duration as u32,
        default_size: 0,
        default_flags: 0,
        color_info: None,
    };
    Ok(DemuxedTrack {
        init,
        payload: payload.into_boxed_slice(),
        samples,
        anchor: RationalTime { ticks: earliest_pts, scale: TS_TIMESCALE, epoch: 0 },
    })
}

/// ATSC A/52 AC-3 syncframe header parser (syncword 0x0B77).
pub(crate) fn parse_ac3_frame_header(h: &[u8]) -> Option<(u32, u32, usize)> {
    if h.len() < 7 || h[0] != 0x0b || h[1] != 0x77 { return None; }
    let fscod = ((h[4] >> 6) & 0x03) as usize;
    let frmsizecod = (h[4] & 0x3f) as usize;
    if fscod >= 3 || frmsizecod >= 38 { return None; }
    let sr = [48000u32, 44100, 32000][fscod];
    // Frame size in 16-bit words per A/52 Table 5.18 for 48kHz / 44.1kHz / 32kHz.
    const WORDS_48: [usize; 19] = [64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 640, 768, 896, 1024, 1152, 1280];
    const WORDS_44: [usize; 19] = [69, 87, 104, 121, 139, 174, 208, 243, 278, 348, 417, 487, 557, 696, 835, 975, 1114, 1253, 1393];
    const WORDS_32: [usize; 19] = [96, 120, 144, 168, 192, 240, 288, 336, 384, 480, 576, 672, 768, 960, 1152, 1344, 1536, 1728, 1920];
    let idx = frmsizecod / 2;
    let words = match fscod {
        0 => WORDS_48[idx],
        1 => WORDS_44[idx] + (frmsizecod & 1),
        2 => WORDS_32[idx],
        _ => return None,
    };
    let frame_len = words * 2;
    let acmod = ((h[6] >> 5) & 0x07) as usize;
    let base_channels = [2u32, 1, 2, 3, 3, 4, 4, 5][acmod];
    let mut bits = BitReader::new(&h[6..]);
    bits.skip_bits(3)?;
    if acmod & 1 != 0 && acmod != 1 { bits.skip_bits(2)?; }
    if acmod & 4 != 0 { bits.skip_bits(2)?; }
    if acmod == 2 { bits.skip_bits(2)?; }
    Some((sr, base_channels + bits.read_bits(1)?, frame_len))
}

fn build_ac3_audio_track(track_id: u32, packets: &[PesPacket]) -> Result<DemuxedTrack, CoreError> {
    let mut payload = Vec::new();
    let mut samples = Vec::new();
    let mut sample_rate = 0u32;
    let mut channels = 0u32;

    for pes in packets {
        let data = &pes.data;
        let mut pos = 0;
        let mut frame_index = 0i64;
        while pos + 7 <= data.len() {
            let Some((sr, ch, frame_len)) = parse_ac3_frame_header(&data[pos..]) else {
                pos += 1;
                continue;
            };
            if pos + frame_len > data.len() { break; }
            if sample_rate == 0 {
                sample_rate = sr;
                channels = ch;
            }
            let frame = &data[pos..pos + frame_len];
            let off = payload.len() as u64;
            payload.extend_from_slice(frame);
            // Each AC-3 syncframe contains 6 blocks * 256 = 1536 PCM samples.
            let dur_90k = (1536i64 * i64::from(TS_TIMESCALE) + i64::from(sr) / 2) / i64::from(sr);
            let pts = pes.pts + frame_index * dur_90k;
            samples.push(ParsedSample {
                ordinal: samples.len() as u32,
                fragment: 0,
                run: 1,
                offset: off,
                length: frame.len() as u64,
                dts: pts,
                pts,
                duration: dur_90k,
                flags: 0,
                independent: true,
                digest: Sha256::digest(frame).to_vec(),
            });
            frame_index += 1;
            pos += frame_len;
        }
    }

    if samples.is_empty() || sample_rate == 0 { return Err(CoreError::Unsupported); }
    let mut config = b"ac-3".to_vec();
    config.extend_from_slice(&sample_rate.to_be_bytes());
    config.extend_from_slice(&channels.to_be_bytes());
    let config_digest = Sha256::digest(&config).to_vec();
    let earliest_pts = samples[0].pts;
    let init = MediaInitialization {
        track_id,
        kind: MediaKind::Audio,
        codec: MediaCodec::Ac3,
        timescale: TS_TIMESCALE,
        digest: config_digest.clone(),
        configuration_digest: config_digest,
        configuration: config,
        width: 0,
        height: 0,
        sample_rate,
        channels,
        nal_length_bytes: 0,
        default_duration: samples[0].duration as u32,
        default_size: 0,
        default_flags: 0,
        color_info: None,
    };
    Ok(DemuxedTrack {
        init,
        payload: payload.into_boxed_slice(),
        samples,
        anchor: RationalTime { ticks: earliest_pts, scale: TS_TIMESCALE, epoch: 0 },
    })
}

/// ETSI TS 102 366 E-AC-3 (Dolby Digital Plus) syncframe header parser (syncword 0x0B77, bsid 11..=16).
pub(crate) fn parse_eac3_frame_header(h: &[u8]) -> Option<(u32, u32, usize, i64)> {
    if h.len() < 6 || h[0] != 0x0b || h[1] != 0x77 { return None; }
    let bsid = (h[5] >> 3) & 0x1f;
    if !(11..=16).contains(&bsid) { return None; }
    let frmsiz = ((((h[2] & 0x07) as usize) << 8) | (h[3] as usize)) + 1;
    let frame_len = frmsiz * 2;
    if frame_len < 6 { return None; }
    let fscod = ((h[4] >> 6) & 0x03) as usize;
    let numblkscod = ((h[4] >> 4) & 0x03) as usize;
    let (sr, num_blocks) = if fscod == 3 {
        let sr2 = *([24000u32, 22050, 16000].get(numblkscod)?);
        (sr2, 6i64)
    } else {
        ([48000u32, 44100, 32000][fscod], [1i64, 2, 3, 6][numblkscod])
    };
    let acmod = ((h[4] >> 1) & 0x07) as usize;
    let lfeon = (h[4] & 0x01) as u32;
    let channels = [2u32, 1, 2, 3, 3, 4, 4, 5][acmod] + lfeon;
    Some((sr, channels, frame_len, num_blocks * 256))
}

fn build_eac3_audio_track(track_id: u32, packets: &[PesPacket]) -> Result<DemuxedTrack, CoreError> {
    let mut payload = Vec::new();
    let mut samples = Vec::new();
    let mut sample_rate = 0u32;
    let mut channels = 0u32;

    for pes in packets {
        let data = &pes.data;
        let mut pos = 0;
        let mut pts_offset = 0i64;
        while pos + 6 <= data.len() {
            let Some((sr, ch, frame_len, spf)) = parse_eac3_frame_header(&data[pos..]) else {
                pos += 1;
                continue;
            };
            if pos + frame_len > data.len() { break; }
            if sample_rate == 0 {
                sample_rate = sr;
                channels = ch;
            }
            let frame = &data[pos..pos + frame_len];
            let off = payload.len() as u64;
            payload.extend_from_slice(frame);
            let dur_90k = (spf * i64::from(TS_TIMESCALE) + i64::from(sr) / 2) / i64::from(sr);
            let pts = pes.pts + pts_offset;
            samples.push(ParsedSample {
                ordinal: samples.len() as u32,
                fragment: 0,
                run: 1,
                offset: off,
                length: frame.len() as u64,
                dts: pts,
                pts,
                duration: dur_90k,
                flags: 0,
                independent: true,
                digest: Sha256::digest(frame).to_vec(),
            });
            pts_offset += dur_90k;
            pos += frame_len;
        }
    }

    if samples.is_empty() || sample_rate == 0 { return Err(CoreError::Unsupported); }
    let mut config = b"ec-3".to_vec();
    config.extend_from_slice(&sample_rate.to_be_bytes());
    config.extend_from_slice(&channels.to_be_bytes());
    let config_digest = Sha256::digest(&config).to_vec();
    let earliest_pts = samples[0].pts;
    let init = MediaInitialization {
        track_id,
        kind: MediaKind::Audio,
        codec: MediaCodec::Eac3,
        timescale: TS_TIMESCALE,
        digest: config_digest.clone(),
        configuration_digest: config_digest,
        configuration: config,
        width: 0,
        height: 0,
        sample_rate,
        channels,
        nal_length_bytes: 0,
        default_duration: samples[0].duration as u32,
        default_size: 0,
        default_flags: 0,
        color_info: None,
    };
    Ok(DemuxedTrack {
        init,
        payload: payload.into_boxed_slice(),
        samples,
        anchor: RationalTime { ticks: earliest_pts, scale: TS_TIMESCALE, epoch: 0 },
    })
}

pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self { Self { data, bit_pos: 0 } }
    fn remaining_bits(&self) -> usize { (self.data.len() * 8).saturating_sub(self.bit_pos) }
    pub(crate) fn read_bits(&mut self, n: usize) -> Option<u32> {
        if n > 32 || n > self.remaining_bits() { return None; }
        let mut val = 0u32;
        for _ in 0..n {
            let byte = self.data[self.bit_pos >> 3];
            let bit = (byte >> (7 - (self.bit_pos & 7))) & 1;
            val = (val << 1) | u32::from(bit);
            self.bit_pos += 1;
        }
        Some(val)
    }
    pub(crate) fn skip_bits(&mut self, n: usize) -> Option<()> {
        if n > self.remaining_bits() { return None; }
        self.bit_pos += n;
        Some(())
    }
    fn read_latm_value(&mut self) -> Option<u64> {
        let bytes = self.read_bits(2)? as usize;
        let mut val = 0u64;
        for _ in 0..=bytes {
            val = (val << 8) | u64::from(self.read_bits(8)?);
        }
        Some(val)
    }
    fn read_bytes(&mut self, len: usize) -> Option<Vec<u8>> {
        if len * 8 > self.remaining_bits() { return None; }
        if (self.bit_pos & 7) == 0 {
            let start = self.bit_pos >> 3;
            self.bit_pos += len * 8;
            return Some(self.data[start..start + len].to_vec());
        }
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.read_bits(8)? as u8);
        }
        Some(out)
    }
}

#[derive(Clone)]
struct LatmConfig {
    sample_rate: u32,
    channels: u32,
    asc: Vec<u8>,
    frame_length_type: u32,
}

fn parse_latm_stream_mux_config(br: &mut BitReader<'_>) -> Option<LatmConfig> {
    let audio_mux_version = br.read_bits(1)?;
    let audio_mux_version_a = if audio_mux_version == 1 { br.read_bits(1)? } else { 0 };
    if audio_mux_version_a != 0 { return None; }
    if audio_mux_version == 1 {
        br.read_latm_value()?; // taraBufferFullness
    }
    let all_same_framing = br.read_bits(1)?;
    if all_same_framing != 1 { return None; }
    let num_sub_frames = br.read_bits(6)?;
    let num_program = br.read_bits(4)?;
    let num_layer = br.read_bits(3)?;
    if num_sub_frames != 0 || num_program != 0 || num_layer != 0 { return None; }

    let asc_len = if audio_mux_version == 1 { Some(br.read_latm_value()? as usize) } else { None };
    let asc_start = br.bit_pos;
    let mut aot = br.read_bits(5)?;
    if aot == 31 { aot = 32 + br.read_bits(6)?; }
    let sr_idx = br.read_bits(4)? as usize;
    let sr = if sr_idx == 15 {
        br.read_bits(24)?
    } else {
        *ADTS_SAMPLE_RATES.get(sr_idx)?
    };
    let ch = br.read_bits(4)?;
    if ch == 0 || ch > 7 { return None; }

    if let Some(total_asc_bits) = asc_len {
        let consumed = br.bit_pos - asc_start;
        if total_asc_bits < consumed { return None; }
        br.skip_bits(total_asc_bits - consumed)?;
    } else {
        // Minimal GASpecificConfig for AAC-LC (aot == 2): frameLengthFlag(1), dependsOnCoreCoder(1), extensionFlag(1).
        let _frame_len_flag = br.read_bits(1)?;
        let depends = br.read_bits(1)?;
        if depends == 1 { br.skip_bits(14)?; }
        let _ext_flag = br.read_bits(1)?;
    }

    let frame_length_type = br.read_bits(3)?;
    match frame_length_type {
        0 => { br.skip_bits(8)?; } // latmBufferFullness
        1 => { br.skip_bits(9)?; }
        3 | 4 | 5 => { br.skip_bits(6)?; }
        6 | 7 => { br.skip_bits(1)?; }
        _ => return None,
    }
    let other_data_present = br.read_bits(1)?;
    if other_data_present == 1 {
        if audio_mux_version == 1 {
            br.read_latm_value()?;
        } else {
            loop {
                let esc = br.read_bits(1)?;
                br.skip_bits(8)?;
                if esc == 0 { break; }
            }
        }
    }
    let crc_present = br.read_bits(1)?;
    if crc_present == 1 { br.skip_bits(8)?; }

    let b0 = (((aot as u8) & 0x1f) << 3) | (((sr_idx as u8) >> 1) & 0x07);
    let b1 = (((sr_idx as u8) & 0x01) << 7) | (((ch as u8) & 0x0f) << 3);
    Some(LatmConfig { sample_rate: sr, channels: if ch == 7 { 8 } else { ch }, asc: vec![b0, b1], frame_length_type })
}

/// ISO/IEC 14496-3 LOAS/LATM AAC demuxer (TS stream_type 0x11).
/// Extracts raw AAC access units and AudioSpecificConfig, emitting MediaCodec::Aac.
fn build_latm_audio_track(track_id: u32, packets: &[PesPacket], saved: &mut Option<LatmConfig>) -> Result<DemuxedTrack, CoreError> {
    let mut payload = Vec::new();
    let mut samples = Vec::new();
    let mut active_cfg = saved.take();

    for pes in packets {
        let data = &pes.data;
        let mut pos = 0;
        let mut frame_index = 0i64;
        while pos + 3 <= data.len() {
            // LOAS AudioSyncStream 11-bit syncword 0x2B7.
            if data[pos] != 0x56 || (data[pos + 1] & 0xe0) != 0xe0 {
                pos += 1;
                continue;
            }
            let mux_len = ((((data[pos + 1] & 0x1f) as usize) << 8) | (data[pos + 2] as usize)) as usize;
            if mux_len == 0 || pos + 3 + mux_len > data.len() {
                break;
            }
            let mux = &data[pos + 3..pos + 3 + mux_len];
            let mut br = BitReader::new(mux);
            if let Some(use_same) = br.read_bits(1) {
                if use_same == 0 {
                    if let Some(cfg) = parse_latm_stream_mux_config(&mut br) {
                        if !samples.is_empty() && active_cfg.as_ref().is_some_and(|old| old.asc != cfg.asc) {
                            // Do not label older samples with the new decoder configuration.
                            samples.clear();
                            payload.clear();
                        }
                        active_cfg = Some(cfg);
                    } else {
                        pos += 3 + mux_len;
                        continue;
                    }
                }
                if let Some(cfg) = active_cfg.as_ref() {
                    if cfg.frame_length_type == 0 {
                        let mut slot_len = 0usize;
                        let mut valid_len = true;
                        loop {
                            let Some(tmp) = br.read_bits(8) else { valid_len = false; break; };
                            slot_len += tmp as usize;
                            if tmp != 255 { break; }
                        }
                        if valid_len && slot_len > 0 {
                            if let Some(raw) = br.read_bytes(slot_len) {
                                let off = payload.len() as u64;
                                payload.extend_from_slice(&raw);
                                let dur_90k = ((1024i64 * i64::from(TS_TIMESCALE)) + i64::from(cfg.sample_rate) / 2)
                                    / i64::from(cfg.sample_rate);
                                let pts = pes.pts + frame_index * dur_90k;
                                samples.push(ParsedSample {
                                    ordinal: samples.len() as u32,
                                    fragment: 0,
                                    run: 1,
                                    offset: off,
                                    length: raw.len() as u64,
                                    dts: pts,
                                    pts,
                                    duration: dur_90k,
                                    flags: 0,
                                    independent: true,
                                    digest: Sha256::digest(&raw).to_vec(),
                                });
                                frame_index += 1;
                            }
                        }
                    }
                }
            }
            pos += 3 + mux_len;
        }
    }

    let cfg = active_cfg.ok_or(CoreError::Unsupported)?;
    if samples.is_empty() { return Err(CoreError::Unsupported); }
    *saved = Some(cfg.clone());
    let config_digest = Sha256::digest(&cfg.asc).to_vec();
    let earliest_pts = samples[0].pts;
    let init = MediaInitialization {
        track_id,
        kind: MediaKind::Audio,
        codec: MediaCodec::Aac,
        timescale: TS_TIMESCALE,
        digest: config_digest.clone(),
        configuration_digest: config_digest,
        configuration: cfg.asc,
        width: 0,
        height: 0,
        sample_rate: cfg.sample_rate,
        channels: cfg.channels,
        nal_length_bytes: 0,
        default_duration: samples[0].duration as u32,
        default_size: 0,
        default_flags: 0,
        color_info: None,
    };
    Ok(DemuxedTrack {
        init,
        payload: payload.into_boxed_slice(),
        samples,
        anchor: RationalTime { ticks: earliest_pts, scale: TS_TIMESCALE, epoch: 0 },
    })
}

#[cfg(test)]
mod presentation_tests {
    use super::*;

    fn frames(pts: &[i64]) -> Vec<ParsedSample> {
        pts.iter().enumerate().map(|(i, &pts)| ParsedSample {
            ordinal: i as u32, fragment: 0, run: 1, offset: i as u64, length: 1,
            dts: i as i64 * 3000, pts, duration: 3000, flags: 0,
            independent: i == 0, digest: vec![],
        }).collect()
    }

    #[test]
    fn reordered_rounding_preserves_source_timestamps_and_decode_order() {
        let pts = [0, 9000, 2910, 6000];
        let mut samples = frames(&pts);
        align_video_durations(&mut samples);
        for (i, sample) in samples.iter().enumerate() {
            assert_eq!((sample.pts, sample.dts, sample.ordinal), (pts[i], i as i64 * 3000, i as u32));
            assert_eq!(sample.duration, [2910, 3000, 3090, 3000][i]);
        }
    }

    #[test]
    fn preserve_discontinuity_duplicates_and_short_frames() {
        for pts in [[0, 3000, 6000], [0, 2910, 2910], [0, 6000, 9000], [0, 2700, 6100]] {
            let mut samples = frames(&pts);
            align_video_durations(&mut samples);
            assert!(samples.iter().all(|s| s.duration == 3000));
        }
        let mut samples = frames(&[0, 190]);
        samples[0].duration = 100;
        align_video_durations(&mut samples);
        assert_eq!(samples[0].duration, 100);
    }

    #[test]
    fn mpeg2_sequence_header_and_keyframe_detection() {
        // 1920x1080 sequence header: 0x00 0x00 0x01 0xB3 + 12-bit 1920 (0x780) + 12-bit 1080 (0x438)
        let seq = [0x00, 0x00, 0x01, 0xB3, 0x78, 0x04, 0x38, 0x33, 0xFF, 0xFF, 0xE0, 0x18];
        let (w, h, cfg) = parse_mpeg2_seq_header(&seq).unwrap();
        assert_eq!((w, h), (1920, 1080));
        assert_eq!(cfg, seq);
        assert!(is_mpeg2_keyframe(&seq));
        // Picture header with I-frame (coding_type = 1 in bits 5..3 of byte +5)
        let i_pic = [0x00, 0x00, 0x01, 0x00, 0x00, 0x08, 0x00, 0x00];
        assert!(is_mpeg2_keyframe(&i_pic));
        // Picture header with P-frame (coding_type = 2 in bits 5..3 of byte +5)
        let p_pic = [0x00, 0x00, 0x01, 0x00, 0x00, 0x10, 0x00, 0x00];
        assert!(!is_mpeg2_keyframe(&p_pic));
    }
}
