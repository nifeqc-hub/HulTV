//! One packet reader for segments, HTTP windows and split encrypted segments.
use super::*;

pub(super) fn layout(bytes: &[u8]) -> Option<(usize, usize)> {
    for start in 0..bytes.len().min(4096) {
        if bytes[start] != TS_SYNC_BYTE { continue; }
        for stride in [TS_PACKET_SIZE, 192, 204, 208] {
            if (0..3).all(|n| {
                let at = start + stride * n;
                bytes.get(at..at + 4).is_some_and(|h| h[0] == TS_SYNC_BYTE && h[3] & 0x30 != 0)
            }) {
                return Some((start, stride));
            }
        }
    }
    None
}

#[derive(Clone, Default)]
struct Continuity {
    last: Option<u8>,
    previous: Vec<u8>,
}

impl Continuity {
    // Some encoders reuse the counter on a new PES. Drop only exact repeats.
    fn accept(&mut self, packet: &[u8], reset: &mut bool) -> bool {
        let cc = packet[3] & 15;
        if !*reset {
            if self.last == Some(cc) && self.previous == packet { return false; }
            if let Some(last) = self.last {
                *reset = cc != (last + 1) % 16 && !(cc == last && packet[1] & 0x40 != 0);
            }
        }
        self.last = Some(cc);
        self.previous.clear();
        self.previous.extend_from_slice(packet);
        true
    }
}

#[derive(Clone, Default)]
struct Section {
    pending: Vec<u8>,
    cc: Continuity,
}

impl Section {
    fn feed(&mut self, payload: &[u8], start: bool, emit: &mut dyn FnMut(&[u8])) {
        let mut bytes = payload;
        if start {
            let Some((&pointer, rest)) = bytes.split_first() else { return; };
            let n = pointer as usize;
            if n > rest.len() { self.pending.clear(); return; }
            if !self.pending.is_empty() && n > 0 {
                self.feed(&rest[..n], false, emit);
            }
            self.pending.clear();
            bytes = &rest[n..];
        } else if self.pending.is_empty() {
            return;
        }
        while !bytes.is_empty() {
            if self.pending.is_empty() && bytes[0] == 0xff { break; }
            if self.pending.len() < 3 {
                let n = (3 - self.pending.len()).min(bytes.len());
                self.pending.extend_from_slice(&bytes[..n]);
                bytes = &bytes[n..];
                if self.pending.len() < 3 { break; }
            }
            let size = 3 + (word(&self.pending[1..]) & 0xfff) as usize;
            if !(12..=1024).contains(&size) {
                self.pending.clear();
                break;
            }
            let n = (size - self.pending.len()).min(bytes.len());
            self.pending.extend_from_slice(&bytes[..n]);
            bytes = &bytes[n..];
            if self.pending.len() == size {
                if self.pending[5] & 1 != 0 { emit(&self.pending[..size - 4]); }
                self.pending.clear();
                if !start { break; }
            }
        }
    }
}

fn word(data: &[u8]) -> u16 { u16::from_be_bytes([data[0], data[1]]) }

#[derive(Clone, Copy, Default, PartialEq)]
struct Tracks {
    video: Option<(u16, MediaCodec)>,
    audio: Option<(u16, TsAudioFormat)>,
}

fn pmt(sec: &[u8], program: u16, prior: Tracks) -> Option<Tracks> {
    if sec.len() < 12 || sec[0] != 2 || word(&sec[3..]) != program { return None; }
    let mut entries = sec.get(12 + (word(&sec[10..]) & 0xfff) as usize..)?;
    let mut result = Tracks::default();
    let mut rank = None;
    while !entries.is_empty() {
        let head = entries.get(..5)?;
        let pid = word(&head[1..]) & 0x1fff;
        let end = 5 + (word(&head[3..]) & 0xfff) as usize;
        let mut desc = entries.get(5..end)?;
        entries = &entries[end..];
        if pid == 0 || pid == 0x1fff { continue; }
        let mut private = None;
        let mut auxiliary = false;
        let mut non_audio_private = false;
        while !desc.is_empty() {
            let next = 2 + *desc.get(1)? as usize;
            let data = desc.get(2..next)?;
            match desc[0] {
                0x7a => private = Some(TsAudioFormat::Eac3),
                0x6a => private = Some(TsAudioFormat::Ac3),
                0x7b => private = Some(TsAudioFormat::Dts),
                0x7f if data.first() == Some(&0x80) => private = Some(TsAudioFormat::Opus),
                0x56 | 0x59 => non_audio_private = true,
                5 if data.starts_with(b"AC-3") => private = Some(TsAudioFormat::Ac3),
                5 if data.starts_with(b"EAC3") => private = Some(TsAudioFormat::Eac3),
                5 if data.starts_with(b"Opus") => private = Some(TsAudioFormat::Opus),
                5 if data.starts_with(b"DTS1") || data.starts_with(b"DTS2") || data.starts_with(b"DTS3") || data.starts_with(b"DTSH") => private = Some(TsAudioFormat::Dts),
                10 => auxiliary |= data.chunks_exact(4).any(|l| matches!(l[3], 2 | 3)),
                _ => {}
            }
            desc = &desc[next..];
        }
        let format = match head[0] {
            STREAM_TYPE_H264 | STREAM_TYPE_HEVC | STREAM_TYPE_MPEG2_VIDEO => {
                let codec = match head[0] {
                    STREAM_TYPE_H264 => MediaCodec::H264,
                    STREAM_TYPE_HEVC => MediaCodec::Hevc,
                    _ => MediaCodec::Mpeg2,
                };
                if result.video.is_none() || prior.video == Some((pid, codec)) {
                    result.video = Some((pid, codec));
                }
                continue;
            }
            STREAM_TYPE_AAC_ADTS => TsAudioFormat::AdtsAac,
            STREAM_TYPE_AAC_LATM => TsAudioFormat::LatmAac,
            STREAM_TYPE_MPEG1_AUDIO | STREAM_TYPE_MPEG2_AUDIO => TsAudioFormat::Mp3,
            STREAM_TYPE_HDMV_LPCM => TsAudioFormat::Pcm,
            STREAM_TYPE_AC3 => TsAudioFormat::Ac3,
            STREAM_TYPE_DTS | STREAM_TYPE_DTS_HD | STREAM_TYPE_DTS_HD_MA => TsAudioFormat::Dts,
            STREAM_TYPE_EAC3 => TsAudioFormat::Eac3,
            STREAM_TYPE_PRIVATE_DATA if !non_audio_private => match private { Some(f) => f, None => continue },
            _ => continue,
        };
        let candidate = Some((pid, format));
        let codec_pref: u8 = match format {
            TsAudioFormat::AdtsAac | TsAudioFormat::LatmAac => 3,
            TsAudioFormat::Ac3 | TsAudioFormat::Eac3 | TsAudioFormat::Opus | TsAudioFormat::Pcm => 2,
            TsAudioFormat::Dts | TsAudioFormat::Mp3 => 1,
        };
        let score = (!auxiliary, prior.audio == candidate, codec_pref);
        if rank.is_none_or(|old| score > old) {
            result.audio = candidate;
            rank = Some(score);
        }
    }
    Some(result)
}

#[derive(Clone)]
struct Elementary {
    cc: Continuity,
    pes: PesAccumulator,
    pending_avc: Option<PesPacket>,
}

impl Elementary {
    fn new() -> Self { Self { cc: Continuity::default(), pes: PesAccumulator::new(), pending_avc: None } }
    fn discard(&mut self) {
        self.pes.started = false;
        self.pes.current.clear();
        self.pending_avc = None;
    }
}

#[derive(Clone)]
pub(crate) struct TsStreamTailState {
    stride: usize,
    carry: Vec<u8>,
    pat: Section,
    pmt: Section,
    program: Option<(u16, u16)>,
    tracks: Tracks,
    video: Elementary,
    audio: Elementary,
    video_init: Option<MediaInitialization>,
    latm: Option<LatmConfig>,
    observed_audio: Option<TsAudioFormat>,
    deferred_payload_bytes: usize,
}

impl TsStreamTailState {
    fn new(stride: usize) -> Self {
        Self {
            stride, carry: Vec::new(), pat: Section::default(), pmt: Section::default(),
            program: None, tracks: Tracks::default(), video: Elementary::new(),
            audio: Elementary::new(), video_init: None, latm: None, observed_audio: None, deferred_payload_bytes: 0,
        }
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.carry.capacity() + self.pat.pending.capacity() + self.pmt.pending.capacity()
            + self.video.pes.current.capacity() + self.audio.pes.current.capacity()
            + self.deferred_payload_bytes
            + self.video.pending_avc.as_ref().map_or(0, |p| p.data.len() + 2 * size_of::<usize>())
            + [&self.video.cc, &self.audio.cc, &self.pat.cc, &self.pmt.cc]
                .iter().map(|cc| cc.previous.capacity()).sum::<usize>()
            + self.latm.as_ref().map_or(0, |c| c.asc.capacity())
            + self.video_init.as_ref().map_or(0, |v| v.configuration.capacity() + 256)
    }

    fn compact_partial(&mut self) {
        for pes in [&mut self.video.pes, &mut self.audio.pes] {
            let cap = pes.current.capacity();
            if cap > 64 * 1024 && cap > pes.current.len().saturating_mul(2) {
                pes.current.shrink_to_fit();
            }
        }
    }

    fn select(&mut self, next: Tracks) {
        if self.tracks.video != next.video {
            self.video = Elementary::new();
            self.video_init = None;
        }
        if self.tracks.audio != next.audio {
            self.audio = Elementary::new();
            self.latm = None;
            self.observed_audio = None;
        }
        self.tracks = next;
    }

    fn packet(&mut self, pkt: &[u8]) -> Result<(), CoreError> {
        let pid = word(&pkt[1..]) & 0x1fff;
        let start = pkt[1] & 0x40 != 0;
        let afc = (pkt[3] >> 4) & 3;
        let offset = if afc & 2 != 0 { 5 + pkt[4] as usize } else { 4 };
        let bad = pkt[1] & 0x80 != 0 || pkt[3] & 0xc0 != 0 || afc == 0 || offset > pkt.len();
        let mut reset = bad || (offset > 5 && pkt[5] & 0x80 != 0);
        let empty = bad || afc & 1 == 0 || offset >= pkt.len();
        if empty && !reset { return Ok(()); }
        if pid == 0 || self.program.is_some_and(|(_, p)| p == pid) {
            let section = if pid == 0 { &mut self.pat } else { &mut self.pmt };
            if empty { *section = Section::default(); return Ok(()); }
            if !section.cc.accept(pkt, &mut reset) { return Ok(()); }
            if reset { section.pending.clear(); }
            let previous = self.program;
            let mut program = previous;
            let mut tracks = self.tracks;
            section.feed(&pkt[offset..], start, &mut |sec| {
                if pid == 0 && sec[0] == 0 && sec[6] == 0 {
                    let mut rows = sec[8..].chunks_exact(4).filter_map(|row| {
                        let number = word(row);
                        let p = word(&row[2..]) & 0x1fff;
                        (number != 0 && p != 0 && p != 0x1fff).then_some((number, p))
                    });
                    if let Some(first) = rows.next() {
                        program = Some(if Some(first.0) == previous.map(|v| v.0) { first } else {
                            rows.find(|r| Some(r.0) == previous.map(|v| v.0)).unwrap_or(first)
                        });
                    }
                } else if let Some((number, p)) = previous {
                    if pid == p {
                        if let Some(next) = pmt(sec, number, tracks) { tracks = next; }
                    }
                }
            });
            if program != previous {
                self.program = program;
                self.pmt = Section::default();
                tracks = Tracks::default();
            }
            self.select(tracks);
        } else {
            let es = if self.tracks.video.is_some_and(|v| v.0 == pid) { &mut self.video }
                else if self.tracks.audio.is_some_and(|a| a.0 == pid) { &mut self.audio }
                else { return Ok(()); };
            if empty { es.discard(); es.cc = Continuity::default(); return Ok(()); }
            if !es.cc.accept(pkt, &mut reset) { return Ok(()); }
            if reset { es.discard(); }
            es.pes.push(start, &pkt[offset..])?;
        }
        Ok(())
    }
}

fn ingest_packets(bytes: &[u8], prior: Option<TsStreamTailState>, final_part: bool,
    cancelled: &dyn Fn() -> bool) -> Result<TsStreamTailState, CoreError> {
    if bytes.len() > 24 * 1024 * 1024 { return Err(CoreError::Budget); }
    let (mut offset, mut state) = match prior {
        Some(state) => (0, state),
        None => {
            let (start, stride) = layout(bytes).ok_or(CoreError::Unsupported)?;
            (start, TsStreamTailState::new(stride))
        }
    };
    // Carry starts at sync, so the stride includes the following M2TS timestamp or FEC.
    if !state.carry.is_empty() {
        let mut carry = std::mem::take(&mut state.carry);
        offset = (state.stride - carry.len()).min(bytes.len());
        carry.extend_from_slice(&bytes[..offset]);
        if !final_part && carry.len() < state.stride { return Err(CoreError::Extent); }
        if carry.len() >= TS_PACKET_SIZE && carry[0] == TS_SYNC_BYTE {
            state.packet(&carry[..TS_PACKET_SIZE])?;
        } else if !final_part { return Err(CoreError::Extent); }
    }
    while offset < bytes.len() {
        if cancelled() { return Err(CoreError::Revoked); }
        let remaining = &bytes[offset..];
        if remaining.len() < state.stride && (!final_part || remaining.len() < TS_PACKET_SIZE) {
            if !final_part {
                if remaining[0] != TS_SYNC_BYTE { return Err(CoreError::Extent); }
                state.carry.extend_from_slice(remaining);
            }
            break;
        }
        if remaining[0] != TS_SYNC_BYTE {
            state.video.discard();
            state.audio.discard();
            state.pat = Section::default();
            state.pmt = Section::default();
            if let Some((skip, stride)) = layout(remaining) {
                offset += skip;
                state.stride = stride;
            } else if remaining.len() < 2 * 208 + 4 {
                if !final_part { return Err(CoreError::Extent); }
                break;
            } else {
                return Err(CoreError::Unsupported);
            }
            continue;
        }
        state.packet(&remaining[..TS_PACKET_SIZE])?;
        offset += state.stride;
    }
    if final_part {
        state.video.pes.finish()?;
        state.audio.pes.finish()?;
    }
    if !final_part { state.compact_partial(); }
    Ok(state)
}

fn read_packets(bytes: &[u8], prior: Option<TsStreamTailState>, final_part: bool,
    cancelled: &dyn Fn() -> bool) -> Result<(DemuxedTs, TsStreamTailState), CoreError> {
    let state = ingest_packets(bytes, prior, final_part, cancelled)?;
    demux_packets(state, final_part, false)
}

// Incomplete direct windows keep continuity counters, the unfinished PES and
// complete packets on the leading track. Never defer speculative HLS prefixes.
pub(crate) fn direct_window(bytes: &[u8], prior: Option<&TsStreamTailState>,
    cancelled: &dyn Fn() -> bool) -> Result<(Option<DemuxedTs>, TsStreamTailState), CoreError> {
    let mut state = ingest_packets(bytes, prior.cloned(), false, cancelled)?;
    if state.video.pes.completed.is_empty() || state.audio.pes.completed.is_empty() {
        state.deferred_payload_bytes = [&state.video.pes, &state.audio.pes].iter().map(|pes| {
            pes.completed.capacity() * std::mem::size_of::<PesPacket>()
                + pes.completed.iter().map(|packet| packet.data.len() + 2 * std::mem::size_of::<usize>()).sum::<usize>()
        }).sum();
        return Ok((None, state));
    }
    demux_packets(state, false, false).map(|(tracks, state)| (Some(tracks), state))
}

fn demux_packets(mut state: TsStreamTailState, final_part: bool, continuation: bool)
    -> Result<(DemuxedTs, TsStreamTailState), CoreError> {
    state.deferred_payload_bytes = 0;
    let mut vp = std::mem::take(&mut state.video.pes.completed);
    if state.tracks.video.is_some_and(|(_, codec)| codec == MediaCodec::H264)
        && (!vp.is_empty() || final_part) {
        vp = avc_access_units(vp, &mut state.video.pending_avc, final_part)?;
    }
    let ap = std::mem::take(&mut state.audio.pes.completed);
    let video = match state.tracks.video {
        Some((pid, codec)) if !vp.is_empty() => {
            Some(build_video_track(pid as u32, codec, &vp, state.video_init.as_ref())?)
        }
        _ => None,
    };
    let audio = match state.tracks.audio {
        Some((pid, format)) if !ap.is_empty() => {
            if let Some(actual) = ap.iter().take(4).find_map(|p| confirmed_audio(&p.data)) {
                state.observed_audio = Some(actual);
            }
            Some(build_audio_track(pid as u32, state.observed_audio.unwrap_or(format), &ap, &mut state.latm)?)
        }
        _ => None,
    };
    if !continuation && ((video.is_none() && audio.is_none())
        || (!final_part && (video.is_none() || audio.is_none()))) {
        return Err(CoreError::Unsupported);
    }
    if !final_part {
        if let Some(v) = &video { state.video_init = Some(v.init.clone()); }
    }
    Ok((DemuxedTs { video, audio }, state))
}

pub(crate) fn demux_ts(bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Result<DemuxedTs, CoreError> {
    demux_ts_with_fallback(bytes, None, cancelled)
}

pub(crate) fn demux_ts_with_fallback(
    bytes: &[u8],
    fallback_video: Option<&MediaInitialization>,
    cancelled: &dyn Fn() -> bool,
) -> Result<DemuxedTs, CoreError> {
    let mut state = ingest_packets(bytes, None, true, cancelled)?;
    if state.video_init.is_none() {
        state.video_init = fallback_video.cloned();
    }
    demux_packets(state, true, false).map(|v| v.0)
}

pub(crate) fn demux_ts_tail(bytes: &[u8], prior: TsStreamTailState,
    cancelled: &dyn Fn() -> bool) -> Result<DemuxedTs, CoreError> {
    continue_window(bytes, prior, true, cancelled).map(|v| v.0)
}

// The initial prefix already established both tracks. An arbitrary byte
// range can contain either track or just the beginning of the next PES.
pub(crate) fn continue_window(bytes: &[u8], prior: TsStreamTailState, final_part: bool,
    cancelled: &dyn Fn() -> bool) -> Result<(DemuxedTs, TsStreamTailState), CoreError> {
    let state = ingest_packets(bytes, Some(prior), final_part, cancelled)?;
    demux_packets(state, final_part, true)
}

pub(crate) fn stream_window(bytes: &[u8], prior: Option<&TsStreamTailState>,
    cancelled: &dyn Fn() -> bool) -> Result<(DemuxedTs, TsStreamTailState), CoreError> {
    read_packets(bytes, prior.cloned(), false, cancelled)
}

pub(crate) fn demux_ts_prefix(bytes: &[u8], cancelled: &dyn Fn() -> bool)
    -> Result<(DemuxedTs, TsStreamTailState), CoreError> {
    stream_window(bytes, None, cancelled)
}
