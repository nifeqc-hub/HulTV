//! Sealed fMP4 resources with a single track or an audio/video pair.
//! It constructs no platform formats and owns no storage/clock policy.
use crate::*;
use sha2::{Digest, Sha256};
use std::cell::Cell;

#[derive(Clone, Copy)]
struct BoxRange { kind: [u8; 4], start: usize, payload: usize, end: usize }
struct Reader<'a> {
    bytes: &'a [u8], boxes: Cell<usize>, cancelled: &'a dyn Fn() -> bool,
}
impl Reader<'_> {
    fn check(&self, at: usize, length: usize, end: usize) -> Result<(), CoreError> {
        if (self.cancelled)() { return Err(CoreError::Revoked); }
        if end > self.bytes.len() || at > end || length > end - at { return Err(CoreError::Extent); }
        Ok(())
    }
    fn u(&self, at: usize, n: usize, end: usize) -> Result<u64, CoreError> {
        self.check(at, n, end)?;
        if n > 8 { return Err(CoreError::Extent); }
        Ok(self.bytes[at..at + n].iter().fold(0, |a, b| (a << 8) | u64::from(*b)))
    }
    fn children(&self, start: usize, end: usize, depth: usize) -> Result<Vec<BoxRange>, CoreError> {
        if depth > 16 { return Err(CoreError::Budget); }
        self.check(start, 0, end)?;
        let mut out = Vec::new();
        let mut at = start;
        while at < end {
            self.check(at, 8, end)?;
            let count = self.boxes.get() + 1;
            if count > 8192 { return Err(CoreError::Budget); }
            self.boxes.set(count);
            let mut size = self.u(at, 4, end)?;
            let header = if size == 1 { size = self.u(at + 8, 8, end)?; 16 } else { 8 };
            if size == 0 {
                if depth != 0 { return Err(CoreError::Unsupported); }
                size = (end - at) as u64;
            }
            if size < header as u64 || size > (end - at) as u64 { return Err(CoreError::Extent); }
            out.try_reserve(1).map_err(|_| CoreError::Allocation)?;
            out.push(BoxRange { kind: self.bytes[at + 4..at + 8].try_into().map_err(|_| CoreError::Extent)?,
                start: at, payload: at + header, end: at + size as usize });
            at += size as usize;
        }
        Ok(out)
    }
    fn inside(&self, b: BoxRange, depth: usize) -> Result<Vec<BoxRange>, CoreError> { self.children(b.payload, b.end, depth) }
    fn version(&self, b: BoxRange, allowed: &[u64]) -> Result<u64, CoreError> {
        self.check(b.payload, 4, b.end)?;
        let v = self.u(b.payload, 1, b.end)?;
        if !allowed.contains(&v) { return Err(CoreError::Unsupported); }
        Ok(v)
    }
}
fn one(boxes: &[BoxRange], kind: &[u8; 4]) -> Result<BoxRange, CoreError> {
    let mut matching = boxes.iter().filter(|b| &b.kind == kind);
    let b = *matching.next().ok_or(CoreError::Unsupported)?;
    if matching.next().is_some() { return Err(CoreError::Unsupported); }
    Ok(b)
}
fn forbidden(boxes: &[BoxRange]) -> bool {
    boxes.iter().any(|b| [*b"senc", *b"saiz", *b"saio", *b"sgpd", *b"sbgp", *b"sinf"].contains(&b.kind))
}
enum EsdsConfig {
    Aac(Vec<u8>),
    MpegAudio,
}

fn asc(r: &Reader<'_>, start: usize, end: usize, depth: usize) -> Result<Option<EsdsConfig>, CoreError> {
    if depth >= 8 { return Err(CoreError::Budget); }
    let mut at = start;
    while at < end {
        let tag = r.u(at, 1, end)?;
        at += 1;
        let mut length = 0;
        let mut terminated = false;
        for _ in 0..4 {
            let byte = r.u(at, 1, end)? as usize;
            at += 1;
            length = (length << 7) | (byte & 127);
            if byte & 128 == 0 { terminated = true; break; }
        }
        if !terminated { return Err(CoreError::Extent); }
        r.check(at, length, end)?;
        let finish = at + length;
        if tag == 5 {
            if !(2..=64).contains(&length) { return Err(CoreError::Unsupported); }
            return Ok(Some(EsdsConfig::Aac(r.bytes[at..finish].to_vec())));
        }
        let child = match tag {
            3 => {
                let flags = r.u(at + 2, 1, finish)?;
                let mut child = at + 3;
                if flags & 128 != 0 { child += 2; }
                if flags & 64 != 0 { child += 1 + r.u(child, 1, finish)? as usize; }
                if flags & 32 != 0 { child += 2; }
                Some(child)
            }
            4 => {
                r.check(at, 13, finish)?;
                let oti = r.u(at, 1, finish)?;
                if matches!(oti, 0x69 | 0x6b) {
                    return Ok(Some(EsdsConfig::MpegAudio));
                }
                if oti != 0x40 { return Err(CoreError::Unsupported); }
                Some(at + 13)
            }
            _ => None,
        };
        if let Some(child) = child {
            r.check(child, 0, finish)?;
            if let Some(value) = asc(r, child, finish, depth + 1)? { return Ok(Some(value)); }
        }
        at = finish;
    }
    Ok(None)
}
struct Bits<'a> { data: &'a [u8], at: usize }
impl Bits<'_> {
    fn take(&mut self, n: usize) -> Result<u32, CoreError> {
        if self.at + n > self.data.len() * 8 { return Err(CoreError::Extent); }
        let mut value = 0;
        for _ in 0..n {
            value = (value << 1) | u32::from((self.data[self.at / 8] >> (7 - self.at % 8)) & 1);
            self.at += 1;
        }
        Ok(value)
    }
}
pub(crate) fn avc(config: &[u8]) -> Result<u32, CoreError> {
    if config.len() < 7 || config[0] != 1 || config[4] & 0xfc != 0xfc || config[5] & 0xe0 != 0xe0 {
        return Err(CoreError::Unsupported);
    }
    let n = u32::from(config[4] & 3) + 1;
    if n == 3 { return Err(CoreError::Unsupported); }
    fn sets(c: &[u8], at: &mut usize, count: usize, kind: u8, total: &mut usize) -> Result<(), CoreError> {
        if count == 0 || count > 32 - *total { return Err(CoreError::Unsupported); }
        for _ in 0..count {
            if *at + 2 > c.len() { return Err(CoreError::Extent); }
            let length = usize::from(c[*at]) * 256 + usize::from(c[*at + 1]);
            *at += 2;
            if length == 0 || length > c.len() - *at || c[*at] & 31 != kind { return Err(CoreError::Extent); }
            *at += length;
            *total += 1;
        }
        Ok(())
    }
    let mut at = 6;
    let mut total = 0;
    sets(config, &mut at, (config[5] & 31) as usize, 7, &mut total)?;
    let pps = *config.get(at).ok_or(CoreError::Extent)? as usize;
    at += 1;
    sets(config, &mut at, pps, 8, &mut total)?;
    if at < config.len() {
        if ![100,110,122,144,44,83,86,118,128,138,139,134,135].contains(&config[1]) || at + 4 > config.len() {
            return Err(CoreError::Unsupported);
        }
        let count = config[at + 3] as usize;
        at += 4;
        if count > 0 { sets(config, &mut at, count, 13, &mut total)?; }
    }
    if at != config.len() { return Err(CoreError::Unsupported); }
    Ok(n)
}

/// Validates ISO/IEC 14496-15 HEVCDecoderConfigurationRecord (hvcC) and returns NAL length size.
pub(crate) fn hevc(config: &[u8]) -> Result<u32, CoreError> {
    if config.len() < 23 || config[0] != 1 { return Err(CoreError::Unsupported); }
    let n = u32::from((config[21] & 3) + 1);
    if n == 3 { return Err(CoreError::Unsupported); }
    let arrays = config[22] as usize;
    let mut at = 23;
    let mut has_vps = false;
    let mut has_sps = false;
    let mut has_pps = false;
    for _ in 0..arrays {
        if at + 3 > config.len() { return Err(CoreError::Extent); }
        let nal_type = config[at] & 0x3f;
        let count = u16::from_be_bytes([config[at + 1], config[at + 2]]) as usize;
        at += 3;
        for _ in 0..count {
            if at + 2 > config.len() { return Err(CoreError::Extent); }
            let len = u16::from_be_bytes([config[at], config[at + 1]]) as usize;
            at += 2;
            if len == 0 || at + len > config.len() { return Err(CoreError::Extent); }
            if len < 2 || config[at] & 0x80 != 0 || (config[at] >> 1) & 63 != nal_type
                || config[at + 1] & 7 == 0 { return Err(CoreError::Unsupported); }
            if nal_type == 32 { has_vps = true; }
            if nal_type == 33 { has_sps = true; }
            if nal_type == 34 { has_pps = true; }
            at += len;
        }
    }
    if at != config.len() || !has_vps || !has_sps || !has_pps { return Err(CoreError::Unsupported); }
    Ok(n)
}

#[cfg(test)]
pub(crate) fn initialization(bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Result<MediaInitialization, CoreError> {
    split_initialization(bytes, cancelled).map(|v| v.0)
}

pub(crate) fn split_initialization(bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Result<(MediaInitialization, RationalTime), CoreError> {
    if bytes.len() > 1024 * 1024 { return Err(CoreError::Budget); }
    let r = Reader { bytes, boxes: Cell::new(0), cancelled };
    let top = r.children(0, bytes.len(), 0)?;
    one(&top, b"ftyp")?;
    let movie = r.inside(one(&top, b"moov")?, 1)?;
    let traks: Vec<_> = movie.iter().copied().filter(|b| b.kind == *b"trak").collect();
    let parse = |trak| {
        let mut offset = RationalTime { ticks: 0, scale: 1, epoch: 0 };
        let init = parse_track(&r, &movie, trak, Some(&mut offset), false)?;
        // A negative trim needs decoder preroll, not a negative programme origin.
        if offset.ticks < 0 { return Err(CoreError::Unsupported); }
        Ok((init, offset))
    };
    if traks.len() == 1 {
        return parse(traks[0]);
    }
    let mut chosen = None;
    for trak in traks {
        let Ok(init) = parse(trak) else { continue; };
        if chosen.replace(init).is_some() { return Err(CoreError::Unsupported); }
    }
    chosen.ok_or(CoreError::Unsupported)
}

pub(crate) fn paired_init(bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Result<([MediaInitialization; 2], [RationalTime; 2]), CoreError> {
    if bytes.len() > 1024 * 1024 { return Err(CoreError::Budget); }
    let r = Reader { bytes, boxes: Cell::new(0), cancelled };
    let top = r.children(0, bytes.len(), 0)?;
    one(&top, b"ftyp")?;
    let movie = r.inside(one(&top, b"moov")?, 1)?;
    let mut video: Option<(MediaInitialization, RationalTime)> = None;
    let mut audio: Option<(MediaInitialization, RationalTime)> = None;
    for trak in movie.iter().copied().filter(|b| b.kind == *b"trak") {
        let mut offset = RationalTime { ticks: 0, scale: 1, epoch: 0 };
        let Ok(init) = parse_track(&r, &movie, trak, Some(&mut offset), false) else { continue; };
        match init.kind {
            MediaKind::Video if video.is_none() => video = Some((init, offset)),
            MediaKind::Audio if audio.is_none() => audio = Some((init, offset)),
            _ => {}
        }
    }
    let (Some((v, vo)), Some((a, ao))) = (video, audio) else { return Err(CoreError::Unsupported); };
    if v.track_id == a.track_id { return Err(CoreError::Unsupported); }
    Ok(([v, a], [vo, ao]))
}

fn parse_track(r: &Reader<'_>, movie: &[BoxRange], entry: BoxRange, edit: Option<&mut RationalTime>, allow_sample_table: bool) -> Result<MediaInitialization, CoreError> {
    let bytes = r.bytes;
    let track = r.inside(entry, 2)?;
    let tkhd = one(&track, b"tkhd")?;
    let tv = r.version(tkhd, &[0, 1])?;
    let track_id = r.u(tkhd.payload + if tv == 1 { 20 } else { 12 }, 4, tkhd.end)? as u32;
    if track_id == 0 { return Err(CoreError::InvalidIdentity); }
    let mdia = r.inside(one(&track, b"mdia")?, 3)?;
    let mdhd = one(&mdia, b"mdhd")?;
    let mv = r.version(mdhd, &[0,1])?;
    let scale = r.u(mdhd.payload + if mv == 1 { 20 } else { 12 }, 4, mdhd.end)? as u32;
    if scale == 0 || scale > i32::MAX as u32 { return Err(CoreError::InvalidTime); }
    if track.iter().any(|b| b.kind == *b"edts") {
        let edits = r.inside(one(&track, b"edts")?, 3)?;
        let e = one(&edits, b"elst")?;
        let width = if r.version(e, &[0,1])? == 1 { 8 } else { 4 };
        let count = r.u(e.payload + 4, 4, e.end)?;
        let mut pos = e.payload + 8;
        let mut delay = RationalTime { ticks: 0, scale: 1, epoch: 0 };
        if count == 2 && edit.is_some() {
            // An empty edit uses the movie timebase. The following media
            // offset uses the track timebase. Preserve the raw packet PTS.
            let header = one(movie, b"mvhd")?;
            let v = r.version(header, &[0,1])?;
            let movie_scale = r.u(header.payload + if v == 1 { 20 } else { 12 }, 4, header.end)? as u32;
            if movie_scale == 0 || r.u(pos + width, width, e.end)? != if width == 8 { u64::MAX } else { u32::MAX as u64 }
                || r.u(pos + 2 * width, 4, e.end)? != 0x10000 { return Err(CoreError::Unsupported); }
            delay = RationalTime { ticks: i64::try_from(r.u(pos, width, e.end)?).map_err(|_| CoreError::Overflow)?,
                scale: movie_scale, epoch: 0 };
            pos += 2 * width + 4;
        } else if count != 1 { return Err(CoreError::Unsupported); }
        let start = r.u(pos + width, width, e.end)?;
        if (!allow_sample_table && r.u(pos, width, e.end)? != 0) || r.u(pos + 2 * width, 4, e.end)? != 0x10000
            || start > (if width == 8 { i64::MAX as u64 } else { i32::MAX as u64 }) {
            return Err(CoreError::Unsupported);
        }
        if let Some(offset) = edit {
            *offset = crate::time::subtract(delay, RationalTime { ticks: start as i64, scale, epoch: 0 })?;
        } else if start != 0 { return Err(CoreError::Unsupported); }
    }
    let hdlr = one(&mdia, b"hdlr")?;
    let handler = r.u(hdlr.payload + 8, 4, hdlr.end)? as u32;
    let kind = match handler { 0x76696465 => MediaKind::Video, 0x736f756e => MediaKind::Audio, _ => return Err(CoreError::Unsupported) };
    let minf = r.inside(one(&mdia, b"minf")?, 4)?;
    let dinf = r.inside(one(&minf, b"dinf")?, 5)?;
    let dref = one(&dinf, b"dref")?;
    if r.u(dref.payload + 4, 4, dref.end)? != 1 { return Err(CoreError::Unsupported); }
    let refs = r.children(dref.payload + 8, dref.end, 6)?;
    let reference = one(&refs, b"url ")?;
    if refs.len() != 1 || reference.end - reference.payload != 4 || r.u(reference.payload, 4, reference.end)? != 1 {
        return Err(CoreError::Unsupported);
    }
    let stbl = r.inside(one(&minf, b"stbl")?, 5)?;
    // AAC roll recovery groups describe decoder preroll, not encryption.
    for b in &stbl {
        if allow_sample_table && matches!(&b.kind, b"sgpd" | b"sbgp")
            && matches!(bytes.get(b.payload + 4..b.payload + 8), Some(b"roll" | b"prol"))
            && b.payload + 8 <= b.end { continue; }
        if forbidden(std::slice::from_ref(b)) { return Err(CoreError::Unsupported); }
    }
    if !allow_sample_table {
        for b in &stbl {
            if [*b"stts", *b"stsc", *b"stsz", *b"stco", *b"co64"].contains(&b.kind)
                && r.u(b.payload + if b.kind == *b"stsz" { 8 } else { 4 }, 4, b.end)? != 0 {
                return Err(CoreError::Unsupported);
            }
        }
    }
    let stsd = one(&stbl, b"stsd")?;
    if r.u(stsd.payload + 4, 4, stsd.end)? != 1 { return Err(CoreError::Unsupported); }
    let entries = r.children(stsd.payload + 8, stsd.end, 6)?;
    if entries.len() != 1 { return Err(CoreError::Unsupported); }
    let entry = entries[0];
    if r.u(entry.payload + 6, 2, entry.end)? != 1 { return Err(CoreError::Unsupported); }
    let mut out = MediaInitialization { track_id, kind,
        codec: if kind == MediaKind::Video { MediaCodec::H264 } else { MediaCodec::Aac },
        timescale: scale,
        digest: Sha256::digest(bytes).to_vec(), configuration_digest: vec![], configuration: vec![],
        width: 0, height: 0, sample_rate: 0, channels: 0, nal_length_bytes: 0,
        default_duration: 0, default_size: 0, default_flags: 0, color_info: None };
    match kind {
        MediaKind::Video => {
            let is_dv = entry.kind == *b"dvh1" || entry.kind == *b"dvhe";
            let is_hevc = entry.kind == *b"hvc1" || entry.kind == *b"hev1" || is_dv;
            let is_avc = entry.kind == *b"avc1" || entry.kind == *b"avc3";
            let is_av1 = entry.kind == *b"av01";
            let is_vp9 = entry.kind == *b"vp09";
            if !is_avc && !is_hevc && !is_av1 && !is_vp9 { return Err(CoreError::Unsupported); }
            r.check(entry.payload, 78, entry.end)?;
            out.width = r.u(entry.payload + 24, 2, entry.end)? as u32;
            out.height = r.u(entry.payload + 26, 2, entry.end)? as u32;
            if out.width == 0 || out.height == 0 { return Err(CoreError::Unsupported); }
            let ext = r.children(entry.payload + 78, entry.end, 7)?;
            if forbidden(&ext) { return Err(CoreError::Unsupported); }
            if is_hevc {
                let config = one(&ext, b"hvcC")?;
                if config.end - config.payload > 65536 { return Err(CoreError::Budget); }
                out.codec = MediaCodec::Hevc;
                out.configuration = bytes[config.payload..config.end].to_vec();
                out.nal_length_bytes = hevc(&out.configuration)?;
            } else if is_av1 {
                let config = one(&ext, b"av1C")?;
                let data = &bytes[config.payload..config.end];
                if data.len() < 4 || data.len() > 65536 || data[0] != 0x81 {
                    return Err(CoreError::Unsupported);
                }
                out.codec = MediaCodec::Av1;
                out.configuration = data.to_vec();
                out.nal_length_bytes = 0;
            } else if is_vp9 {
                let config = one(&ext, b"vpcC")?;
                let data = &bytes[config.payload..config.end];
                if data.len() < 12 || data.len() > 65536 || data[0] != 1 {
                    return Err(CoreError::Unsupported);
                }
                out.codec = MediaCodec::Vp9;
                out.configuration = data.to_vec();
                out.nal_length_bytes = 0;
            } else {
                let config = one(&ext, b"avcC")?;
                if config.end - config.payload > 65536 { return Err(CoreError::Budget); }
                out.codec = MediaCodec::H264;
                out.configuration = bytes[config.payload..config.end].to_vec();
                // Older fMP4 files write zero in the two reserved AVC header fields.
                // Canonicalize those fields without relaxing parameter-set validation.
                if out.configuration.len() >= 6 && out.configuration[4] & 0xfc == 0
                    && out.configuration[5] & 0xe0 == 0 {
                    out.configuration[4] |= 0xfc;
                    out.configuration[5] |= 0xe0;
                }
                out.nal_length_bytes = avc(&out.configuration)?;
            }
            if let Ok((width,height,_)) = crate::ts::video_geometry(out.codec,&out.configuration) {
                out.width = width;
                out.height = height;
            }
            let mut dv_boxes = ext.iter().filter(|b| matches!(&b.kind,b"dvcC"|b"dvvC"));
            let dv_present = dv_boxes.next();
            if let Some(dv) = dv_present {
                let cfg = &bytes[dv.payload..dv.end];
                if !is_hevc || dv_boxes.next().is_some() || !(5..=64).contains(&cfg.len())
                    || !matches!(cfg[2] >> 1,5|8) || cfg[3] & 7 != 5 {
                    return Err(CoreError::Unsupported);
                }
            } else if is_dv { return Err(CoreError::Unsupported); }
            out.color_info = extract_video_color_info(bytes, &ext, is_hevc, is_dv, &out.configuration);
            if dv_present.is_some() && out.color_info.is_none() { return Err(CoreError::Unsupported); }
        }
        MediaKind::Audio => {
            if r.u(entry.payload + 8, 2, entry.end)? != 0 { return Err(CoreError::Unsupported); }
            r.check(entry.payload, 28, entry.end)?;
            let ext = r.children(entry.payload + 28, entry.end, 7)?;
            if forbidden(&ext) { return Err(CoreError::Unsupported); }
            if entry.kind == *b"ac-3" || entry.kind == *b"ec-3" {
                let is_eac3 = entry.kind == *b"ec-3";
                out.codec = if is_eac3 { MediaCodec::Eac3 } else { MediaCodec::Ac3 };
                let ch = r.u(entry.payload + 16, 2, entry.end)? as u32;
                let sr = (r.u(entry.payload + 24, 4, entry.end)? >> 16) as u32;
                let cfg_tag = if is_eac3 { b"dec3" } else { b"dac3" };
                let cfg = one(&ext, cfg_tag)?;
                let data = &bytes[cfg.payload..cfg.end];
                if data.len() < (if is_eac3 { 5 } else { 3 }) || data.len() > 256 {
                    return Err(CoreError::Unsupported);
                }
                let (fscod,layout) = if is_eac3 { (data[2] >> 6,data[3]) } else { (data[0] >> 6,data[1] >> 2) };
                let base = [2,1,2,3,3,4,4,5][usize::from((layout >> 1) & 7)] + u32::from(layout & 1);
                out.channels = if is_eac3 && data[4] & 0x1e != 0 && ch > base && ch <= 8 { ch } else { base };
                out.sample_rate = match fscod {
                    0 => 48000, 1 => 44100, 2 => 32000,
                    _ if is_eac3 && matches!(sr,16000|22050|24000) => sr,
                    _ => return Err(CoreError::Unsupported),
                };
                out.configuration = data.to_vec();
            } else if entry.kind == *b"Opus" {
                let cfg = one(&ext, b"dOps")?;
                let data = &bytes[cfg.payload..cfg.end];
                if data.len() < 11 || data.len() > 256 || data[0] != 0 {
                    return Err(CoreError::Unsupported);
                }
                let channels = u32::from(data[1]);
                if !(1..=8).contains(&channels) { return Err(CoreError::Unsupported); }
                out.codec = MediaCodec::Opus;
                out.channels = channels;
                out.sample_rate = 48000;
                out.configuration = data.to_vec();
            } else if entry.kind == *b"fLaC" {
                let dfla = one(&ext, b"dfLa")?;
                let data = &bytes[dfla.payload..dfla.end];
                // dfLa fullbox: 4-byte version/flags + METADATA_BLOCK_HEADER(4) + STREAMINFO(34)
                if data.len() < 42 || data[0] != 0 { return Err(CoreError::Unsupported); }
                let si = &data[8..42];
                let sr = (u32::from(si[10]) << 12) | (u32::from(si[11]) << 4) | (u32::from(si[12]) >> 4);
                let channels = ((u32::from(si[12]) >> 1) & 0x07) + 1;
                if sr == 0 || !(1..=8).contains(&channels) { return Err(CoreError::Unsupported); }
                let mut cfg = Vec::with_capacity(42);
                cfg.extend_from_slice(b"fLaC");
                cfg.extend_from_slice(&[0x80, 0x00, 0x00, 0x22]);
                cfg.extend_from_slice(si);
                out.codec = MediaCodec::Flac;
                out.channels = channels;
                out.sample_rate = sr;
                out.configuration = cfg;
            } else if matches!(&entry.kind, b"dtsc" | b"dtsh" | b"dtse" | b"dtsl" | b"dtsx") {
                let ch = r.u(entry.payload + 16, 2, entry.end)? as u32;
                let sr = (r.u(entry.payload + 24, 4, entry.end)? >> 16) as u32;
                if sr == 0 || !(1..=8).contains(&ch) { return Err(CoreError::Unsupported); }
                out.codec = MediaCodec::Dts;
                out.channels = ch;
                out.sample_rate = sr;
                out.configuration = entry.kind.to_vec();
            } else if matches!(&entry.kind, b"lpcm" | b"sowt" | b"twos" | b"ipcm" | b"fpcm" | b"raw ") {
                let ch = r.u(entry.payload + 16, 2, entry.end)? as u32;
                let sample_size = r.u(entry.payload + 18, 2, entry.end)? as u32;
                let sr = (r.u(entry.payload + 24, 4, entry.end)? >> 16) as u32;
                if sr == 0 || !(1..=8).contains(&ch) { return Err(CoreError::Unsupported); }
                let (bits, big_endian, is_float, is_signed): (u8, u8, u8, u8) = match &entry.kind {
                    b"sowt" => (16, 0, 0, 1),
                    b"twos" => (16, 1, 0, 1),
                    b"raw " => (8, 0, 0, 0),
                    b"fpcm" => (if sample_size == 64 { 64 } else { 32 }, 0, 1, 1),
                    b"ipcm" => {
                        let (mut b, mut be) = (sample_size.clamp(8, 32) as u8, 1u8);
                        if let Some(pcmc) = ext.iter().find(|x| x.kind == *b"pcmC") {
                            let d = &bytes[pcmc.payload..pcmc.end];
                            if d.len() >= 6 {
                                be = u8::from((d[4] & 1) == 0);
                                if d[5] >= 8 { b = d[5]; }
                            }
                        }
                        (b, be, 0, 1)
                    }
                    _ => (if sample_size >= 8 { sample_size.min(32) as u8 } else { 16 }, 0, 0, 1),
                };
                out.codec = MediaCodec::Pcm;
                out.channels = ch;
                out.sample_rate = sr;
                out.configuration = vec![bits, big_endian, is_float, is_signed];
            } else if entry.kind == *b".mp3" {
                let ch = r.u(entry.payload + 16, 2, entry.end)? as u32;
                let sr = (r.u(entry.payload + 24, 4, entry.end)? >> 16) as u32;
                if sr == 0 || !(1..=2).contains(&ch) { return Err(CoreError::Unsupported); }
                out.codec = MediaCodec::Mp3;
                out.channels = ch;
                out.sample_rate = sr;
                out.configuration = Vec::new();
            } else {
                if entry.kind != *b"mp4a" { return Err(CoreError::Unsupported); }
                let esds = one(&ext, b"esds")?;
                r.version(esds, &[0])?;
                let cfg = match asc(&r, esds.payload + 4, esds.end, 0)?.ok_or(CoreError::Unsupported)? {
                    EsdsConfig::MpegAudio => {
                        let ch = r.u(entry.payload + 16, 2, entry.end)? as u32;
                        let sr = (r.u(entry.payload + 24, 4, entry.end)? >> 16) as u32;
                        if sr == 0 || !(1..=2).contains(&ch) { return Err(CoreError::Unsupported); }
                        out.codec = MediaCodec::Mp3;
                        out.channels = ch;
                        out.sample_rate = sr;
                        out.configuration = Vec::new();
                        None
                    }
                    EsdsConfig::Aac(cfg) => Some(cfg),
                };
                if let Some(cfg) = cfg {
                out.configuration = cfg;
                let mut bits = Bits { data: &out.configuration, at: 0 };
                let aot = bits.take(5)?;
                if !matches!(aot, 2 | 5 | 29) { return Err(CoreError::Unsupported); }
                let rates = [96000,88200,64000,48000,44100,32000,24000,22050,16000,12000,11025,8000,7350];
                let frequency = bits.take(4)? as usize;
                let core_rate = if frequency == 15 { bits.take(24)? } else { *rates.get(frequency).ok_or(CoreError::Unsupported)? };
                out.channels = bits.take(4)?;
                if core_rate == 0 || !(1..=7).contains(&out.channels) { return Err(CoreError::Unsupported); }
                if out.channels == 7 { out.channels = 8; }
                if matches!(aot, 5 | 29) {
                    // Explicit hierarchical HE-AAC v1 (SBR) / v2 (PS): read extension sampling frequency + core AOT.
                    let ext_freq = bits.take(4)? as usize;
                    let ext_rate = if ext_freq == 15 { bits.take(24)? } else { *rates.get(ext_freq).ok_or(CoreError::Unsupported)? };
                    let core_aot = bits.take(5)?;
                    if core_aot != 2 || bits.take(3)? != 0 { return Err(CoreError::Unsupported); }
                    out.sample_rate = ext_rate;
                    if aot == 29 && out.channels == 1 { out.channels = 2; }
                } else {
                    if bits.take(3)? != 0 { return Err(CoreError::Unsupported); }
                    out.sample_rate = core_rate;
                    let remaining_nonzero = (bits.at..bits.data.len()*8).any(|i| (bits.data[i/8] >> (7-i%8)) & 1 != 0);
                    if remaining_nonzero {
                        if bits.take(11)? != 0x2b7 { return Err(CoreError::Unsupported); }
                        let ext_aot = bits.take(5)?;
                        if ext_aot != 5 { return Err(CoreError::Unsupported); }
                        let sbr_present = bits.take(1)?;
                        if sbr_present == 1 {
                            let ext_freq = bits.take(4)? as usize;
                            let ext_rate = if ext_freq == 15 { bits.take(24)? } else { *rates.get(ext_freq).ok_or(CoreError::Unsupported)? };
                            out.sample_rate = ext_rate;
                            if bits.data.len() * 8 >= bits.at + 12 {
                                let rem = (bits.at..bits.data.len()*8).any(|i| (bits.data[i/8] >> (7-i%8)) & 1 != 0);
                                if rem && bits.take(11)? == 0x548 && bits.take(1)? == 1 && out.channels == 1 {
                                    out.channels = 2;
                                }
                            }
                        }
                        while bits.at < bits.data.len() * 8 { if bits.take(1)? != 0 { return Err(CoreError::Unsupported); } }
                    }
                }
                }
            }
        }
    }
    out.configuration_digest = Sha256::digest(&out.configuration).to_vec();
    if !allow_sample_table {
        let mvex = r.inside(one(&movie, b"mvex")?, 2)?;
        let mut defaults = None;
        for item in mvex.iter().filter(|b| b.kind == *b"trex") {
            if r.u(item.payload + 4, 4, item.end)? == u64::from(track_id) && defaults.replace(*item).is_some() {
                return Err(CoreError::InvalidIdentity);
            }
        }
        let trex = defaults.ok_or(CoreError::Unsupported)?;
        r.version(trex, &[0])?;
        if r.u(trex.payload + 4, 4, trex.end)? != u64::from(track_id) || r.u(trex.payload + 8, 4, trex.end)? != 1 {
            return Err(CoreError::Unsupported);
        }
        out.default_duration = r.u(trex.payload + 12, 4, trex.end)? as u32;
        out.default_size = r.u(trex.payload + 16, 4, trex.end)? as u32;
        out.default_flags = r.u(trex.payload + 20, 4, trex.end)? as u32;
    }
    Ok(out)
}

pub(crate) struct ParsedUnit {
    pub samples: Vec<ParsedSample>, pub fragments: u32,
    pub anchor: RationalTime, pub index: RationalTime,
}
fn signed(value: u64) -> i64 { i64::from(value as u32 as i32) }
fn add(a: i64, b: i64) -> Result<i64, CoreError> { a.checked_add(b).ok_or(CoreError::Overflow) }
fn field(r: &Reader<'_>, at: &mut usize, end: usize, flags: u64, mask: u64, fallback: u32) -> Result<u32, CoreError> {
    if flags & mask == 0 { return Ok(fallback); }
    let v = r.u(*at, 4, end)? as u32;
    *at += 4;
    Ok(v)
}
#[cfg(test)]
pub(crate) fn unit(bytes: &[u8], origin: u64, init: &MediaInitialization, cancelled: &dyn Fn() -> bool) -> Result<ParsedUnit, CoreError> {
    split_unit(bytes, origin, init, RationalTime { ticks: 0, scale: 1, epoch: 0 }, cancelled)
}

pub(crate) fn split_unit(bytes: &[u8], origin: u64, init: &MediaInitialization, edit: RationalTime, cancelled: &dyn Fn() -> bool) -> Result<ParsedUnit, CoreError> {
    parse_units(bytes, origin, std::slice::from_ref(init), Some(edit), cancelled)?.pop().ok_or(CoreError::Unsupported)
}

// One parse and one network body. Compact each sample into its own track
// once so retiring video cannot invalidate pending audio, or vice versa.
fn reconcile_fmp4_audio_init(init: &mut MediaInitialization, payload: &[u8], samples: &[ParsedSample]) {
    if init.kind != MediaKind::Audio || samples.is_empty() {
        return;
    }
    if init.codec == MediaCodec::Mp3 {
        if let Some(first) = samples.first() {
            let start = first.offset as usize;
            let len = first.length as usize;
            if len >= 2 && start + 2 <= payload.len() && payload[start] == 0xff && (payload[start + 1] & 0xe0) == 0xe0 {
                let layer = (payload[start + 1] >> 1) & 0x03;
                if layer == 2 {
                    init.codec = MediaCodec::Mp2;
                }
            }
        }
        return;
    }
    if init.codec != MediaCodec::Aac || init.configuration.len() < 2 {
        return;
    }
    let aot = init.configuration[0] >> 3;
    let freq_idx = ((init.configuration[0] & 0x07) << 1) | (init.configuration[1] >> 7);
    if aot != 2 || freq_idx >= 13 {
        return;
    }
    let cfg_ch = (init.configuration[1] >> 3) & 0x0f;
    let mut sampled = 0usize;
    let mut all_sce_tag0 = true;
    let mut all_cpe = true;
    let mut sizes = [0usize; 8];
    for s in samples.iter().take(8) {
        let start = s.offset as usize;
        let len = s.length as usize;
        if len == 0 || start + len > payload.len() {
            continue;
        }
        let b0 = payload[start];
        if (b0 & 0xfe) != 0x00 {
            all_sce_tag0 = false;
        }
        if (b0 >> 5) != 1 {
            all_cpe = false;
        }
        sizes[sampled] = len;
        sampled += 1;
    }
    if sampled < 2 {
        return;
    }
    sizes[..sampled].sort_unstable();
    let median_size = sizes[sampled / 2];
    let target_ch: Option<u8> = if init.channels == 2 && cfg_ch == 2 && all_sce_tag0 && init.sample_rate >= 44_100 && median_size >= 360 {
        // Broadcast AAC-LC streams (e.g. ISDB-T NHK) can switch to 5.1 surround
        // (leading ID_SCE tag=0 + 2*CPE + LFE) while leaving init.mp4 esds at 2ch.
        Some(6)
    } else if init.channels == 6 && cfg_ch == 6 && all_cpe {
        // Conversely, a 5.1 init.mp4 carrying 2.0 stereo frames (leading ID_CPE).
        Some(2)
    } else {
        None
    };
    if let Some(new_ch) = target_ch {
        init.channels = u32::from(new_ch);
        init.configuration[1] = (init.configuration[1] & 0x87) | (new_ch << 3);
        let cfg_digest = Sha256::digest(&init.configuration).to_vec();
        let mut init_hash = Sha256::new();
        init_hash.update(&init.digest);
        init_hash.update(&cfg_digest);
        init.configuration_digest = cfg_digest;
        init.digest = init_hash.finalize().to_vec();
    }
}

pub(crate) fn paired_unit(bytes: &[u8], origin: u64, pair: &[MediaInitialization; 2], cancelled: &dyn Fn() -> bool)
    -> Result<crate::ts::DemuxedTs, CoreError> {
    let parsed = parse_units(bytes, origin, pair, None, cancelled)?;
    let mut tracks = pair.iter().zip(parsed).map(|(init, mut unit)| {
        let mut payload = Vec::with_capacity(unit.samples.iter().map(|s| s.length as usize).sum());
        for s in &mut unit.samples {
            let start = s.offset as usize;
            s.offset = payload.len() as u64;
            payload.extend_from_slice(&bytes[start..start + s.length as usize]);
        }
        let mut track_init = init.clone();
        reconcile_fmp4_audio_init(&mut track_init, &payload, &unit.samples);
        crate::ts::DemuxedTrack { init: track_init, payload: payload.into_boxed_slice(),
            samples: unit.samples, anchor: unit.anchor }
    });
    Ok(crate::ts::DemuxedTs { video: tracks.next(), audio: tracks.next() })
}

fn parse_stbl_track(
    r: &Reader<'_>,
    bytes: &[u8],
    trak: BoxRange,
    init: MediaInitialization,
    shift: i64,
) -> Result<crate::ts::DemuxedTrack, CoreError> {
    let track = r.inside(trak, 2)?;
    let mdia = r.inside(one(&track, b"mdia")?, 3)?;
    let minf = r.inside(one(&mdia, b"minf")?, 4)?;
    let stbl = r.inside(one(&minf, b"stbl")?, 5)?;

    let stsz = one(&stbl, b"stsz")?;
    r.version(stsz, &[0])?;
    let fixed_size = r.u(stsz.payload + 4, 4, stsz.end)? as u32;
    let sample_count = r.u(stsz.payload + 8, 4, stsz.end)? as usize;
    if sample_count == 0 || sample_count > 4096 { return Err(CoreError::Budget); }
    let mut sizes = Vec::with_capacity(sample_count);
    if fixed_size != 0 {
        sizes.resize(sample_count, fixed_size);
    } else {
        for idx in 0..sample_count {
            sizes.push(r.u(stsz.payload + 12 + idx * 4, 4, stsz.end)? as u32);
        }
    }

    let stts = one(&stbl, b"stts")?;
    r.version(stts, &[0])?;
    let stts_count = r.u(stts.payload + 4, 4, stts.end)? as usize;
    let mut durations = Vec::with_capacity(sample_count);
    for idx in 0..stts_count {
        let n = r.u(stts.payload + 8 + idx * 8, 4, stts.end)? as usize;
        let d = r.u(stts.payload + 12 + idx * 8, 4, stts.end)? as i64;
        if d <= 0 || durations.len().saturating_add(n) > sample_count { return Err(CoreError::InvalidTime); }
        durations.resize(durations.len() + n, d);
    }
    if durations.len() != sample_count { return Err(CoreError::InvalidTime); }

    let mut cto = vec![0i64; sample_count];
    if let Some(ctts) = stbl.iter().copied().find(|b| b.kind == *b"ctts") {
        let ver = r.version(ctts, &[0, 1])?;
        let ctts_count = r.u(ctts.payload + 4, 4, ctts.end)? as usize;
        let mut cursor = 0usize;
        for idx in 0..ctts_count {
            let n = r.u(ctts.payload + 8 + idx * 8, 4, ctts.end)? as usize;
            let raw = r.u(ctts.payload + 12 + idx * 8, 4, ctts.end)? as u32;
            let off = if ver == 1 { (raw as i32) as i64 } else { i64::from(raw) };
            for _ in 0..n {
                if cursor < sample_count { cto[cursor] = off; cursor += 1; }
            }
        }
    }

    let mut sync_set: Option<std::collections::HashSet<u32>> = None;
    if let Some(stss) = stbl.iter().copied().find(|b| b.kind == *b"stss") {
        r.version(stss, &[0])?;
        let count = r.u(stss.payload + 4, 4, stss.end)? as usize;
        let mut set = std::collections::HashSet::with_capacity(count.min(4096));
        for idx in 0..count {
            set.insert(r.u(stss.payload + 8 + idx * 4, 4, stss.end)? as u32);
        }
        sync_set = Some(set);
    }

    let mut chunk_offsets = Vec::new();
    if let Some(stco) = stbl.iter().copied().find(|b| b.kind == *b"stco") {
        r.version(stco, &[0])?;
        let count = r.u(stco.payload + 4, 4, stco.end)? as usize;
        chunk_offsets.reserve(count.min(4096));
        for idx in 0..count {
            chunk_offsets.push(r.u(stco.payload + 8 + idx * 4, 4, stco.end)?);
        }
    } else if let Some(co64) = stbl.iter().copied().find(|b| b.kind == *b"co64") {
        r.version(co64, &[0])?;
        let count = r.u(co64.payload + 4, 4, co64.end)? as usize;
        chunk_offsets.reserve(count.min(4096));
        for idx in 0..count {
            chunk_offsets.push(r.u(co64.payload + 8 + idx * 8, 8, co64.end)?);
        }
    } else {
        return Err(CoreError::Unsupported);
    }

    let stsc = one(&stbl, b"stsc")?;
    r.version(stsc, &[0])?;
    let stsc_count = r.u(stsc.payload + 4, 4, stsc.end)? as usize;
    if stsc_count == 0 { return Err(CoreError::Unsupported); }
    if stsc_count > sample_count || stsc_count > stsc.end.saturating_sub(stsc.payload + 8) / 12 { return Err(CoreError::Extent); }
    let mut stsc_entries = Vec::with_capacity(stsc_count);
    for idx in 0..stsc_count {
        let first_chunk = r.u(stsc.payload + 8 + idx * 12, 4, stsc.end)? as usize;
        let samples_per_chunk = r.u(stsc.payload + 12 + idx * 12, 4, stsc.end)? as usize;
        if first_chunk == 0 || samples_per_chunk == 0 { return Err(CoreError::Unsupported); }
        stsc_entries.push((first_chunk, samples_per_chunk));
    }

    let total_payload: usize = sizes.iter().try_fold(0usize, |a, &s| a.checked_add(s as usize).ok_or(CoreError::Budget))?;
    if total_payload == 0 || total_payload > 24 * 1024 * 1024 { return Err(CoreError::Budget); }
    let mut payload = Vec::with_capacity(total_payload);
    let mut samples = Vec::with_capacity(sample_count);
    let mut dts = shift;
    let mut sample_idx = 0usize;
    for (chunk_idx, &chunk_off) in chunk_offsets.iter().enumerate() {
        if sample_idx >= sample_count { break; }
        let chunk_num = chunk_idx + 1;
        let spc = stsc_entries.iter().rev()
            .find(|&&(first, _)| first <= chunk_num)
            .map(|&(_, spc)| spc)
            .ok_or(CoreError::Unsupported)?;
        let mut cur_off = usize::try_from(chunk_off).map_err(|_| CoreError::Extent)?;
        for _ in 0..spc {
            if sample_idx >= sample_count { break; }
            let sz = sizes[sample_idx] as usize;
            let end_off = cur_off.checked_add(sz).ok_or(CoreError::Extent)?;
            let slice = bytes.get(cur_off..end_off).ok_or(CoreError::Extent)?;
            let out_off = payload.len() as u64;
            payload.extend_from_slice(slice);
            let pts = dts.checked_add(cto[sample_idx]).ok_or(CoreError::Overflow)?;
            let dur = durations[sample_idx];
            let independent = sync_set.as_ref().is_none_or(|set| set.contains(&((sample_idx + 1) as u32)));
            samples.push(ParsedSample {
                ordinal: sample_idx as u32,
                fragment: 0,
                run: 1,
                offset: out_off,
                length: sz as u64,
                dts,
                pts,
                duration: dur,
                flags: 0,
                independent,
                digest: Sha256::digest(slice).to_vec(),
            });
            dts = dts.checked_add(dur).ok_or(CoreError::Overflow)?;
            cur_off = end_off;
            sample_idx += 1;
        }
    }
    if samples.len() != sample_count { return Err(CoreError::Extent); }
    let earliest_pts = samples.iter().map(|s| s.pts).min().ok_or(CoreError::Unsupported)?;
    Ok(crate::ts::DemuxedTrack {
        anchor: RationalTime { ticks: earliest_pts, scale: init.timescale, epoch: 0 },
        init,
        payload: payload.into_boxed_slice(),
        samples,
    })
}

/// Demuxes a direct progressive or self-contained fragmented ISO-BMFF (MP4/fMP4) buffer.
pub(crate) fn demux_isobmff(bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Result<crate::ts::DemuxedTs, CoreError> {
    if bytes.len() > 24 * 1024 * 1024 { return Err(CoreError::Budget); }
    let r = Reader { bytes, boxes: Cell::new(0), cancelled };
    let top = r.children(0, bytes.len(), 0)?;
    let movie_box = one(&top, b"moov")?;
    let movie = r.inside(movie_box, 1)?;
    let has_moof = top.iter().any(|b| b.kind == *b"moof");
    let mut video_entry: Option<(BoxRange, MediaInitialization, i64)> = None;
    let mut audio_entry: Option<(BoxRange, MediaInitialization, i64)> = None;
    for trak in movie.iter().copied().filter(|b| b.kind == *b"trak") {
        let mut edit = RationalTime { ticks: 0, scale: 1, epoch: 0 };
        let Ok(init) = parse_track(&r, &movie, trak, Some(&mut edit), !has_moof) else { continue; };
        let shift = i64::try_from(i128::from(edit.ticks) * i128::from(init.timescale) / i128::from(edit.scale))
            .map_err(|_| CoreError::Overflow)?;
        match init.kind {
            MediaKind::Video if video_entry.is_none() => video_entry = Some((trak, init, shift)),
            MediaKind::Audio if audio_entry.is_none() => audio_entry = Some((trak, init, shift)),
            _ => {}
        }
    }
    if video_entry.is_none() && audio_entry.is_none() {
        return Err(CoreError::Unsupported);
    }
    if has_moof {
        let mut inits = Vec::new();
        if let Some((_, v, _)) = &video_entry { inits.push(v.clone()); }
        if let Some((_, a, _)) = &audio_entry { inits.push(a.clone()); }
        let parsed = parse_units(bytes, 0, &inits, None, cancelled)?;
        let mut video = None;
        let mut audio = None;
        for (init, mut unit) in inits.into_iter().zip(parsed) {
            let mut payload = Vec::with_capacity(unit.samples.iter().map(|s| s.length as usize).sum());
            for s in &mut unit.samples {
                let start = s.offset as usize;
                s.offset = payload.len() as u64;
                payload.extend_from_slice(&bytes[start..start + s.length as usize]);
            }
            let track = crate::ts::DemuxedTrack {
                init: init.clone(), payload: payload.into_boxed_slice(),
                samples: unit.samples, anchor: unit.anchor,
            };
            if init.kind == MediaKind::Video { video = Some(track); } else { audio = Some(track); }
        }
        return Ok(crate::ts::DemuxedTs { video, audio });
    }
    let video = video_entry.map(|(trak, init, shift)| parse_stbl_track(&r, bytes, trak, init, shift)).transpose()?;
    let audio = audio_entry.map(|(trak, init, shift)| parse_stbl_track(&r, bytes, trak, init, shift)).transpose()?;
    Ok(crate::ts::DemuxedTs { video, audio })
}

#[derive(Clone)]
struct ProgSample {
    file_offset: u64,
    size: u32,
    dts: i64,
    pts: i64,
    duration: i64,
    independent: bool,
}

#[derive(Clone)]
struct ProgTrack {
    init: MediaInitialization,
    samples: std::sync::Arc<[ProgSample]>,
    next: usize,
}

#[derive(Clone)]
enum IsoBmffMode {
    Probing,
    Fragmented {
        inits: Vec<MediaInitialization>,
        pending_moof: Option<(u64, Vec<u8>)>,
    },
    Progressive {
        video: Option<ProgTrack>,
        audio: Option<ProgTrack>,
    },
}

/// Streaming state for multi-GB MP4 / fMP4 playback over bounded HTTP windows.
pub(crate) struct IsoBmffStreamTail {
    residual: Vec<u8>,
    file_pos: u64,
    skip_remaining: u64,
    duration_ms: Option<u64>,
    mode: IsoBmffMode,
}

impl IsoBmffStreamTail {
    pub(crate) fn duration_ms(&self) -> Option<u64> { self.duration_ms }

    pub(crate) fn position_ms(&self) -> Option<u64> {
        let IsoBmffMode::Progressive { video, audio } = &self.mode else { return None; };
        let track = video.as_ref().or(audio.as_ref())?;
        let sample = track.samples.get(track.next)?;
        Some((sample.pts.max(0) as u128 * 1000 / u128::from(track.init.timescale)) as u64)
    }

    pub(crate) fn seek_ms(&mut self, target_ms: u64) -> Result<u64, CoreError> {
        let IsoBmffMode::Progressive { video, audio } = &mut self.mode else {
            return Err(CoreError::Unsupported);
        };
        let (target_offset, anchor_ms) = if let Some(vt) = video.as_mut() {
            let target_ticks = ((target_ms as u128) * u128::from(vt.init.timescale) / 1000) as i64;
            let mut best_idx = 0usize;
            for (idx, s) in vt.samples.iter().enumerate() {
                if s.pts > target_ticks { break; }
                if s.independent { best_idx = idx; }
            }
            vt.next = best_idx;
            let kf = &vt.samples[best_idx];
            let kf_ms = (kf.pts.max(0) as u128 * 1000 / u128::from(vt.init.timescale.max(1))) as u64;
            (kf.file_offset, kf_ms)
        } else if let Some(at) = audio.as_mut() {
            let target_ticks = ((target_ms as u128) * u128::from(at.init.timescale) / 1000) as i64;
            let idx = at.samples.partition_point(|s| s.pts < target_ticks).min(at.samples.len().saturating_sub(1));
            at.next = idx;
            let s = &at.samples[idx];
            let s_ms = (s.pts.max(0) as u128 * 1000 / u128::from(at.init.timescale.max(1))) as u64;
            (s.file_offset, s_ms)
        } else {
            return Err(CoreError::Unsupported);
        };
        let mut min_offset = target_offset;
        if video.is_some() {
            if let Some(at) = audio.as_mut() {
                let a_ticks = ((anchor_ms as u128) * u128::from(at.init.timescale) / 1000) as i64;
                let a_idx = at.samples.partition_point(|s| s.pts < a_ticks).min(at.samples.len().saturating_sub(1));
                at.next = a_idx;
                min_offset = min_offset.min(at.samples[a_idx].file_offset);
            }
        }
        self.residual.clear();
        self.skip_remaining = 0;
        self.file_pos = min_offset;
        Ok(min_offset)
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.residual.capacity() + match &self.mode {
            IsoBmffMode::Probing => 0,
            IsoBmffMode::Fragmented { pending_moof, .. } => {
                pending_moof.as_ref().map_or(0, |(_, v)| v.capacity())
            }
            IsoBmffMode::Progressive { video, audio } => {
                let sz = std::mem::size_of::<ProgSample>();
                video.as_ref().map_or(0, |t| t.samples.len() * sz)
                    + audio.as_ref().map_or(0, |t| t.samples.len() * sz)
            }
        }
    }
}

fn build_prog_track(
    r: &Reader<'_>,
    trak: BoxRange,
    init: MediaInitialization,
    shift: i64,
) -> Result<ProgTrack, CoreError> {
    let track = r.inside(trak, 2)?;
    let mdia = r.inside(one(&track, b"mdia")?, 3)?;
    let minf = r.inside(one(&mdia, b"minf")?, 4)?;
    let stbl = r.inside(one(&minf, b"stbl")?, 5)?;

    let stsz = one(&stbl, b"stsz")?;
    r.version(stsz, &[0])?;
    let fixed_size = r.u(stsz.payload + 4, 4, stsz.end)? as u32;
    let sample_count = r.u(stsz.payload + 8, 4, stsz.end)? as usize;
    if sample_count == 0 || sample_count > 400_000 { return Err(CoreError::Budget); }
    let mut sizes = Vec::with_capacity(sample_count);
    if fixed_size != 0 {
        sizes.resize(sample_count, fixed_size);
    } else {
        for idx in 0..sample_count {
            sizes.push(r.u(stsz.payload + 12 + idx * 4, 4, stsz.end)? as u32);
        }
    }

    let stts = one(&stbl, b"stts")?;
    r.version(stts, &[0])?;
    let stts_count = r.u(stts.payload + 4, 4, stts.end)? as usize;
    let mut durations = Vec::with_capacity(sample_count);
    for idx in 0..stts_count {
        let n = r.u(stts.payload + 8 + idx * 8, 4, stts.end)? as usize;
        let d = r.u(stts.payload + 12 + idx * 8, 4, stts.end)? as i64;
        if d <= 0 || durations.len().saturating_add(n) > sample_count { return Err(CoreError::InvalidTime); }
        durations.resize(durations.len() + n, d);
    }
    if durations.len() != sample_count { return Err(CoreError::InvalidTime); }

    let mut cto = vec![0i64; sample_count];
    if let Some(ctts) = stbl.iter().copied().find(|b| b.kind == *b"ctts") {
        let ver = r.version(ctts, &[0, 1])?;
        let ctts_count = r.u(ctts.payload + 4, 4, ctts.end)? as usize;
        let mut cursor = 0usize;
        for idx in 0..ctts_count {
            let n = r.u(ctts.payload + 8 + idx * 8, 4, ctts.end)? as usize;
            let raw = r.u(ctts.payload + 12 + idx * 8, 4, ctts.end)? as u32;
            let off = if ver == 1 { (raw as i32) as i64 } else { i64::from(raw) };
            for _ in 0..n {
                if cursor < sample_count { cto[cursor] = off; cursor += 1; }
            }
        }
    }

    let mut sync_set: Option<std::collections::HashSet<u32>> = None;
    if let Some(stss) = stbl.iter().copied().find(|b| b.kind == *b"stss") {
        r.version(stss, &[0])?;
        let count = r.u(stss.payload + 4, 4, stss.end)? as usize;
        let mut set = std::collections::HashSet::with_capacity(count.min(4096));
        for idx in 0..count {
            set.insert(r.u(stss.payload + 8 + idx * 4, 4, stss.end)? as u32);
        }
        sync_set = Some(set);
    }

    let mut chunk_offsets = Vec::new();
    if let Some(stco) = stbl.iter().copied().find(|b| b.kind == *b"stco") {
        r.version(stco, &[0])?;
        let count = r.u(stco.payload + 4, 4, stco.end)? as usize;
        chunk_offsets.reserve(count.min(4096));
        for idx in 0..count {
            chunk_offsets.push(r.u(stco.payload + 8 + idx * 4, 4, stco.end)?);
        }
    } else if let Some(co64) = stbl.iter().copied().find(|b| b.kind == *b"co64") {
        r.version(co64, &[0])?;
        let count = r.u(co64.payload + 4, 4, co64.end)? as usize;
        chunk_offsets.reserve(count.min(4096));
        for idx in 0..count {
            chunk_offsets.push(r.u(co64.payload + 8 + idx * 8, 8, co64.end)?);
        }
    } else {
        return Err(CoreError::Unsupported);
    }

    let stsc = one(&stbl, b"stsc")?;
    r.version(stsc, &[0])?;
    let stsc_count = r.u(stsc.payload + 4, 4, stsc.end)? as usize;
    if stsc_count == 0 { return Err(CoreError::Unsupported); }
    if stsc_count > sample_count || stsc_count > stsc.end.saturating_sub(stsc.payload + 8) / 12 { return Err(CoreError::Extent); }
    let mut stsc_entries = Vec::with_capacity(stsc_count);
    for idx in 0..stsc_count {
        let first_chunk = r.u(stsc.payload + 8 + idx * 12, 4, stsc.end)? as usize;
        let samples_per_chunk = r.u(stsc.payload + 12 + idx * 12, 4, stsc.end)? as usize;
        if first_chunk == 0 || samples_per_chunk == 0 { return Err(CoreError::Unsupported); }
        stsc_entries.push((first_chunk, samples_per_chunk));
    }

    let mut samples = Vec::with_capacity(sample_count);
    let mut dts = shift;
    let mut sample_idx = 0usize;
    for (chunk_idx, &chunk_off) in chunk_offsets.iter().enumerate() {
        if sample_idx >= sample_count { break; }
        let chunk_num = chunk_idx + 1;
        let spc = stsc_entries.iter().rev()
            .find(|&&(first, _)| first <= chunk_num)
            .map(|&(_, spc)| spc)
            .ok_or(CoreError::Unsupported)?;
        let mut cur_off = chunk_off;
        for _ in 0..spc {
            if sample_idx >= sample_count { break; }
            let sz = sizes[sample_idx];
            let pts = dts.checked_add(cto[sample_idx]).ok_or(CoreError::Overflow)?;
            let dur = durations[sample_idx];
            let independent = sync_set.as_ref().is_none_or(|set| set.contains(&((sample_idx + 1) as u32)));
            samples.push(ProgSample { file_offset: cur_off, size: sz, dts, pts, duration: dur, independent });
            dts = dts.checked_add(dur).ok_or(CoreError::Overflow)?;
            cur_off = cur_off.checked_add(u64::from(sz)).ok_or(CoreError::Overflow)?;
            sample_idx += 1;
        }
    }
    if samples.len() != sample_count { return Err(CoreError::Extent); }
    Ok(ProgTrack { init, samples: samples.into(), next: 0 })
}

fn read_mp4_box_header(buf: &[u8], pos: usize) -> Option<(u64, [u8; 4], usize)> {
    if pos + 8 > buf.len() { return None; }
    let s32 = u32::from_be_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as u64;
    let kind: [u8; 4] = buf[pos + 4..pos + 8].try_into().ok()?;
    if s32 == 1 {
        if pos + 16 > buf.len() { return None; }
        let s64 = u64::from_be_bytes(buf[pos + 8..pos + 16].try_into().ok()?);
        if s64 < 16 { return None; }
        Some((s64, kind, 16))
    } else if s32 >= 8 {
        Some((s32, kind, 8))
    } else {
        None
    }
}

/// Demuxes a streaming window of an arbitrarily large fragmented MP4 or fast-start progressive MP4.
// Random access is restricted to a regular file already opened by the host.
// Positional reads leave the transport cursor untouched, including on failure.
pub(crate) fn local_index(file: &std::fs::File, target: u64) -> Result<(IsoBmffStreamTail, u64), CoreError> {
    use std::os::unix::fs::FileExt;
    let attr = file.metadata().map_err(|_| CoreError::Extent)?;
    if !attr.is_file() { return Err(CoreError::Unsupported); }
    let mut pos = 0u64;
    for _ in 0..256 {
        let mut header = [0u8; 16];
        file.read_exact_at(&mut header, pos).map_err(|_| CoreError::Extent)?;
        let (size, kind, _) = read_mp4_box_header(&header, 0).ok_or(CoreError::Unsupported)?;
        if size > attr.len().saturating_sub(pos) { return Err(CoreError::Extent); }
        if &kind == b"moov" {
            if size > 12 * 1024 * 1024 { return Err(CoreError::Budget); }
            let mut bytes = vec![0; size as usize];
            file.read_exact_at(&mut bytes, pos).map_err(|_| CoreError::Extent)?;
            let (_, mut tail) = demux_isobmff_window(&bytes, None, &|| false)?;
            if tail.duration_ms.is_some_and(|ms| target >= ms) { return Err(CoreError::InvalidTime); }
            let offset = tail.seek_ms(target)?;
            if offset >= attr.len() { return Err(CoreError::Extent); }
            return Ok((tail, offset));
        }
        pos += size;
    }
    Err(CoreError::Budget)
}

pub(crate) fn demux_isobmff_window(
    bytes: &[u8],
    prior: Option<&IsoBmffStreamTail>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(Option<crate::ts::DemuxedTs>, IsoBmffStreamTail), CoreError> {
    if cancelled() { return Err(CoreError::Revoked); }
    let mut tail = match prior {
        Some(p) => IsoBmffStreamTail {
            residual: Vec::new(),
            file_pos: p.file_pos,
            skip_remaining: p.skip_remaining,
            duration_ms: p.duration_ms,
            mode: p.mode.clone(),
        },
        None => IsoBmffStreamTail {
            residual: Vec::new(),
            file_pos: 0,
            skip_remaining: 0,
            duration_ms: None,
            mode: IsoBmffMode::Probing,
        },
    };

    let mut input = bytes;
    if tail.skip_remaining > 0 {
        let take = (tail.skip_remaining as usize).min(input.len());
        tail.skip_remaining -= take as u64;
        tail.file_pos = tail.file_pos.saturating_add(take as u64);
        input = &input[take..];
        if input.is_empty() {
            return Ok((None, tail));
        }
    }

    let residual_len = prior.map_or(0, |p| p.residual.len());
    let buf_file_start = tail.file_pos.saturating_sub(residual_len as u64);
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
    let buf_file_end = buf_file_start.saturating_add(buf.len() as u64);
    tail.file_pos = buf_file_end;

    // Progressive mode: extract all complete samples whose byte range lies within [buf_file_start..buf_file_end].
    if let IsoBmffMode::Progressive { video, audio } = &mut tail.mode {
        let extract = |pt: &mut ProgTrack| -> Result<Option<crate::ts::DemuxedTrack>, CoreError> {
            let mut payload = Vec::new();
            let mut samples = Vec::new();
            while pt.next < pt.samples.len() && samples.len() < 2048 {
                if cancelled() { return Err(CoreError::Revoked); }
                let s = &pt.samples[pt.next];
                let s_end = s.file_offset.checked_add(u64::from(s.size)).ok_or(CoreError::Overflow)?;
                if s.file_offset < buf_file_start {
                    // Sample preceded our window (e.g. non-interleaved far-apart track); skip cleanly.
                    pt.next += 1;
                    continue;
                }
                if s_end > buf_file_end { break; }
                let rel_start = (s.file_offset - buf_file_start) as usize;
                let rel_end = (s_end - buf_file_start) as usize;
                let slice = &buf[rel_start..rel_end];
                let out_off = payload.len() as u64;
                payload.extend_from_slice(slice);
                samples.push(ParsedSample {
                    ordinal: samples.len() as u32,
                    fragment: 0,
                    run: 1,
                    offset: out_off,
                    length: u64::from(s.size),
                    dts: s.dts,
                    pts: s.pts,
                    duration: s.duration,
                    flags: 0,
                    independent: s.independent,
                    digest: Sha256::digest(slice).to_vec(),
                });
                pt.next += 1;
            }
            if samples.is_empty() { return Ok(None); }
            let earliest_pts = samples.iter().map(|s| s.pts).min().ok_or(CoreError::Unsupported)?;
            Ok(Some(crate::ts::DemuxedTrack {
                anchor: RationalTime { ticks: earliest_pts, scale: pt.init.timescale, epoch: 0 },
                init: pt.init.clone(),
                payload: payload.into_boxed_slice(),
                samples,
            }))
        };
        let v_out = video.as_mut().map(extract).transpose()?.flatten();
        let a_out = audio.as_mut().map(extract).transpose()?.flatten();
        let next_needed = [
            video.as_ref().and_then(|t| t.samples.get(t.next)).map(|s| s.file_offset),
            audio.as_ref().and_then(|t| t.samples.get(t.next)).map(|s| s.file_offset),
        ].into_iter().flatten().min();
        if let Some(keep_from) = next_needed {
            if keep_from >= buf_file_start && keep_from < buf_file_end {
                let rel = (keep_from - buf_file_start) as usize;
                if buf.len() - rel <= 2 * 1024 * 1024 {
                    tail.residual = buf[rel..].to_vec();
                }
            }
        }
        if v_out.is_none() && a_out.is_none() {
            return Ok((None, tail));
        }
        return Ok((Some(crate::ts::DemuxedTs { video: v_out, audio: a_out }), tail));
    }

    // Probing or Fragmented mode: parse top-level ISO-BMFF boxes sequentially.
    let mut pos = 0usize;
    let mut emitted_video: Option<crate::ts::DemuxedTrack> = None;
    let mut emitted_audio: Option<crate::ts::DemuxedTrack> = None;

    while pos < buf.len() {
        if cancelled() { return Err(CoreError::Revoked); }
        let Some((box_size, kind, _hdr_len)) = read_mp4_box_header(buf, pos) else {
            if buf.len() - pos < 16 { break; }
            return Err(CoreError::Unsupported);
        };
        let avail = (buf.len() - pos) as u64;
        match &kind {
            b"moov" => {
                if box_size > 12 * 1024 * 1024 { return Err(CoreError::Budget); }
                if box_size > avail { break; }
                let moov_slice = &buf[pos..pos + box_size as usize];
                let r = Reader { bytes: moov_slice, boxes: Cell::new(0), cancelled };
                let top = r.children(0, moov_slice.len(), 0)?;
                let movie = r.inside(one(&top, b"moov")?, 1)?;
                if let Ok(mvhd) = one(&movie, b"mvhd") {
                    if let Ok(ver) = r.version(mvhd, &[0, 1]) {
                        let (scale_off, dur_off, dur_len) = if ver == 1 { (20, 24, 8) } else { (12, 16, 4) };
                        if let (Ok(scale), Ok(dur)) = (
                            r.u(mvhd.payload + scale_off, 4, mvhd.end),
                            r.u(mvhd.payload + dur_off, dur_len, mvhd.end),
                        ) {
                            if scale > 0 && dur > 0 && dur != u64::MAX && !(ver == 0 && dur == u32::MAX as u64) {
                                tail.duration_ms = Some(((u128::from(dur) * 1000) / u128::from(scale)) as u64);
                            }
                        }
                    }
                }
                let is_fragmented = movie.iter().any(|b| b.kind == *b"mvex");
                let mut v_entry: Option<(BoxRange, MediaInitialization, i64)> = None;
                let mut a_entry: Option<(BoxRange, MediaInitialization, i64)> = None;
                for trak in movie.iter().copied().filter(|b| b.kind == *b"trak") {
                    let mut edit = RationalTime { ticks: 0, scale: 1, epoch: 0 };
                    let Ok(init) = parse_track(&r, &movie, trak, Some(&mut edit), !is_fragmented) else { continue; };
                    let shift = i64::try_from(i128::from(edit.ticks) * i128::from(init.timescale) / i128::from(edit.scale))
                        .map_err(|_| CoreError::Overflow)?;
                    match init.kind {
                        MediaKind::Video if v_entry.is_none() => v_entry = Some((trak, init, shift)),
                        MediaKind::Audio if a_entry.is_none() => a_entry = Some((trak, init, shift)),
                        _ => {}
                    }
                }
                if v_entry.is_none() && a_entry.is_none() { return Err(CoreError::Unsupported); }
                if is_fragmented {
                    let mut inits = Vec::new();
                    if let Some((_, v, _)) = v_entry { inits.push(v); }
                    if let Some((_, a, _)) = a_entry { inits.push(a); }
                    tail.mode = IsoBmffMode::Fragmented { inits, pending_moof: None };
                } else {
                    let video = v_entry.map(|(t, init, shift)| build_prog_track(&r, t, init, shift)).transpose()?;
                    let audio = a_entry.map(|(t, init, shift)| build_prog_track(&r, t, init, shift)).transpose()?;
                    tail.mode = IsoBmffMode::Progressive { video, audio };
                    pos += box_size as usize;
                    // Re-run progressive extraction on the remaining bytes of this same window!
                    tail.residual = buf[pos..].to_vec();
                    let next_tail = tail;
                    return demux_isobmff_window(&[], Some(&next_tail), cancelled);
                }
                pos += box_size as usize;
            }
            b"moof" => {
                if box_size > 2 * 1024 * 1024 { return Err(CoreError::Budget); }
                if box_size > avail { break; }
                let moof_file_off = buf_file_start + pos as u64;
                if let IsoBmffMode::Fragmented { pending_moof, .. } = &mut tail.mode {
                    *pending_moof = Some((moof_file_off, buf[pos..pos + box_size as usize].to_vec()));
                }
                pos += box_size as usize;
            }
            b"mdat" => {
                if matches!(tail.mode, IsoBmffMode::Probing) {
                    // Non-faststart progressive MP4 (mdat before moov) cannot be streamed sequentially without Range seek.
                    return Err(CoreError::Unsupported);
                }
                if box_size > 4 * 1024 * 1024 { return Err(CoreError::Budget); }
                if box_size > avail { break; }
                if let IsoBmffMode::Fragmented { inits, pending_moof } = &mut tail.mode {
                    if let Some((moof_off, moof_bytes)) = pending_moof.take() {
                        let mdat_slice = &buf[pos..pos + box_size as usize];
                        let mut frag = Vec::with_capacity(moof_bytes.len() + mdat_slice.len());
                        frag.extend_from_slice(&moof_bytes);
                        frag.extend_from_slice(mdat_slice);
                        let parsed = parse_units(&frag, moof_off, inits, None, cancelled)?;
                        for (init, mut unit) in inits.iter().zip(parsed) {
                            let mut payload = Vec::with_capacity(unit.samples.iter().map(|s| s.length as usize).sum());
                            for s in &mut unit.samples {
                                let start = s.offset as usize;
                                s.offset = payload.len() as u64;
                                payload.extend_from_slice(&frag[start..start + s.length as usize]);
                            }
                            let track = crate::ts::DemuxedTrack {
                                init: init.clone(),
                                payload: payload.into_boxed_slice(),
                                samples: unit.samples,
                                anchor: unit.anchor,
                            };
                            if init.kind == MediaKind::Video {
                                emitted_video = Some(track);
                            } else {
                                emitted_audio = Some(track);
                            }
                        }
                        pos += box_size as usize;
                        // Emit one fragment per window call so we never overwrite an earlier fragment.
                        break;
                    }
                }
                pos += box_size as usize;
            }
            _ => {
                if box_size <= avail {
                    pos += box_size as usize;
                } else {
                    tail.skip_remaining = box_size - avail;
                    pos = buf.len();
                    break;
                }
            }
        }
    }

    tail.residual = buf[pos..].to_vec();
    if emitted_video.is_none() && emitted_audio.is_none() {
        return Ok((None, tail));
    }
    Ok((Some(crate::ts::DemuxedTs { video: emitted_video, audio: emitted_audio }), tail))
}

fn parse_units(bytes: &[u8], origin: u64, tracks: &[MediaInitialization], split_edit: Option<RationalTime>, cancelled: &dyn Fn() -> bool)
    -> Result<Vec<ParsedUnit>, CoreError> {
    if bytes.len() > 24 * 1024 * 1024 { return Err(CoreError::Budget); }
    let origin = i64::try_from(origin).map_err(|_| CoreError::Overflow)?;
    let r = Reader { bytes, boxes: Cell::new(0), cancelled };
    let top = r.children(0, bytes.len(), 0)?;
    let mut indices = vec![None; tracks.len()];
    for sidx in top.iter().copied().filter(|b| b.kind == *b"sidx") {
        let id = r.u(sidx.payload + 4, 4, sidx.end)?;
        let slot = if tracks.len() == 1 { 0 } else {
            let Some(pos) = tracks.iter().position(|t| u64::from(t.track_id) == id) else { continue; };
            pos
        };
        if indices[slot].is_some() { return Err(CoreError::Unsupported); }
        let version = r.version(sidx, &[0,1])?;
        let scale = r.u(sidx.payload + 8, 4, sidx.end)? as u32;
        let earliest = r.u(sidx.payload + 12, if version == 0 { 4 } else { 8 }, sidx.end)?;
        let count = r.u(sidx.payload + if version == 0 { 22 } else { 30 }, 2, sidx.end)? as usize;
        let refs = sidx.payload + if version == 0 { 24 } else { 32 };
        if scale == 0 || scale > i32::MAX as u32 || earliest > i64::MAX as u64 || count == 0 || count >= 8192 || refs + count * 12 != sidx.end {
            return Err(CoreError::InvalidTime);
        }
        for i in 0..count { if r.u(refs + i * 12, 4, sidx.end)? & 0x80000000 != 0 { return Err(CoreError::Unsupported); } }
        indices[slot] = Some(RationalTime { ticks: earliest as i64, scale, epoch: 0 });
    }
    let mdats: Vec<_> = top.iter().filter(|b| b.kind == *b"mdat").collect();
    let moofs: Vec<_> = top.iter().filter(|b| b.kind == *b"moof").collect();
    if mdats.is_empty() || moofs.is_empty() { return Err(CoreError::Unsupported); }
    let mut queues = vec![Vec::<ParsedSample>::new(); tracks.len()];
    let mut ends = vec![None; tracks.len()];
    let mut extents = Vec::new();
    let mut run = 0;
    for (fragment, moof) in moofs.iter().enumerate() {
        let children = r.inside(**moof, 1)?;
        let mut implicit_base = moof.start as i64;
        let mut seen = 0u8;
        for traf in children.iter().copied().filter(|b| b.kind == *b"traf") {
            let fields = r.inside(traf, 2)?;
            if forbidden(&fields) { return Err(CoreError::Unsupported); }
            let tfhd = one(&fields, b"tfhd")?;
            r.version(tfhd, &[0])?;
            let id = r.u(tfhd.payload + 4, 4, tfhd.end)?;
            let Some(slot) = tracks.iter().position(|t| u64::from(t.track_id) == id) else { continue; };
            if seen & (1 << slot) != 0 { return Err(CoreError::Unsupported); }
            seen |= 1 << slot;
            let init = &tracks[slot];
            let samples = &mut queues[slot];
            let mut prior_end = ends[slot];
            let flags = r.u(tfhd.payload + 1, 3, tfhd.end)?;
            if flags & !0x02003b != 0 || flags & 0x020001 == 0x020001 {
                return Err(CoreError::Unsupported);
            }
            let mut at = tfhd.payload + 8;
            let base = if flags & 1 != 0 {
                let v = i64::try_from(r.u(at, 8, tfhd.end)?).map_err(|_| CoreError::Overflow)?;
                at += 8;
                add(v, -origin)?
            } else if flags & 0x020000 != 0 {
                moof.start as i64
            } else { implicit_base };
            if flags & 2 != 0 { if r.u(at, 4, tfhd.end)? != 1 { return Err(CoreError::Unsupported); } at += 4; }
            let duration = field(&r, &mut at, tfhd.end, flags, 8, init.default_duration)?;
            let size = field(&r, &mut at, tfhd.end, flags, 16, init.default_size)?;
            let default_flags = field(&r, &mut at, tfhd.end, flags, 32, init.default_flags)?;
            if at != tfhd.end { return Err(CoreError::Extent); }
            let tfdt = one(&fields, b"tfdt")?;
            let v = r.version(tfdt, &[0,1])?;
            let mut dts = i64::try_from(r.u(tfdt.payload + 4, if v == 1 { 8 } else { 4 }, tfdt.end)?).map_err(|_| CoreError::Overflow)?;
            let mut next_offset = None;
            let mut runs = 0;
            for trun in fields.iter().filter(|b| b.kind == *b"trun") {
                runs += 1;
                run += 1;
                let v = r.version(*trun, &[0,1])?;
                let flags = r.u(trun.payload + 1, 3, trun.end)?;
                if flags & !0xf05 != 0 || (flags & 4 != 0 && flags & 0x400 != 0) { return Err(CoreError::Unsupported); }
                let count = r.u(trun.payload + 4, 4, trun.end)? as usize;
                if count == 0 || count > 8192 - extents.len() { return Err(CoreError::Budget); }
                samples.try_reserve_exact(count).map_err(|_| CoreError::Allocation)?;
                let mut at = trun.payload + 8;
                let mut offset = if flags & 1 != 0 {
                    let v = add(base, signed(r.u(at, 4, trun.end)?))?;
                    at += 4;
                    v
                } else { next_offset.unwrap_or(base) };
                let first_flags = if flags & 4 != 0 { let f = r.u(at, 4, trun.end)? as u32; at += 4; Some(f) } else { None };
                for i in 0..count {
                    let duration = field(&r, &mut at, trun.end, flags, 0x100, duration)?;
                    let size = field(&r, &mut at, trun.end, flags, 0x200, size)?;
                    let sf = field(&r, &mut at, trun.end, flags, 0x400, if i == 0 { first_flags.unwrap_or(default_flags) } else { default_flags })?;
                    let cto = if flags & 0x800 != 0 {
                        let raw = r.u(at, 4, trun.end)?; at += 4;
                        if v == 1 { signed(raw) } else { raw as i64 }
                    } else { 0 };
                    let pts = add(dts, cto)?;
                    if duration == 0 || size == 0 || size > 1024 * 1024 { return Err(CoreError::Budget); }
                    let finish = add(offset, i64::from(size))?;
                    if offset < 0 || finish > bytes.len() as i64 || !mdats.iter().any(|b| offset >= b.payload as i64 && finish <= b.end as i64) {
                        return Err(CoreError::Extent);
                    }
                    if prior_end.is_some_and(|prior| dts < prior) { return Err(CoreError::InvalidTime); }
                    let data = &bytes[offset as usize..finish as usize];
                    let independent = if init.kind == MediaKind::Video {
                        if matches!(init.codec, MediaCodec::Av1 | MediaCodec::Vp9) {
                            (sf & 0x0001_0000) == 0 && (((sf >> 24) & 3) == 2 || samples.is_empty())
                        } else {
                            let n = init.nal_length_bytes as usize;
                            let mut nal = offset as usize;
                            let mut count = 0;
                            let mut vcl = false;
                            let mut idr = false;
                            while nal < finish as usize {
                                let len = r.u(nal, n, finish as usize)? as usize;
                                nal += n;
                                if len == 0 || len > finish as usize - nal || bytes[nal] & 128 != 0 { return Err(CoreError::Extent); }
                                count += 1;
                                if count > 4096 { return Err(CoreError::Budget); }
                                if init.codec == MediaCodec::Hevc {
                                    let kind = (bytes[nal] >> 1) & 0x3f;
                                    vcl |= kind <= 31;
                                    idr |= (16..=21).contains(&kind);
                                } else {
                                    let kind = bytes[nal] & 31;
                                    vcl |= (1..=5).contains(&kind);
                                    idr |= kind == 5;
                                }
                                nal += len;
                            }
                            if !vcl { return Err(CoreError::Unsupported); }
                            idr
                        }
                    } else if matches!(init.codec, MediaCodec::Flac | MediaCodec::Pcm) {
                        if duration == 0 { return Err(CoreError::Unsupported); }
                        true
                    } else {
                        let frames: &[u64] = match init.codec {
                            MediaCodec::Aac => &[1024, 2048],
                            MediaCodec::Ac3 => &[1536],
                            MediaCodec::Eac3 => &[256,512,768,1536],
                            MediaCodec::Opus => &[120,240,480,960,1920,2880],
                            MediaCodec::Mp2 => &[1152],
                            MediaCodec::Mp3 => &[576, 1152],
                            MediaCodec::Dts => &[256, 512, 1024, 2048, 4096],
                            _ => return Err(CoreError::Unsupported),
                        };
                        let observed = u64::from(duration) * u64::from(init.sample_rate);
                        // The last AAC access unit may be trimmed to the movie duration.
                        let trimmed = init.codec == MediaCodec::Aac && fragment + 1 == moofs.len()
                            && i + 1 == count && !fields.iter().any(|b| b.kind == *b"trun" && b.start > trun.start)
                            && observed < 1024 * u64::from(init.timescale);
                        if !trimmed && !frames.iter().any(|&n| observed.abs_diff(n * u64::from(init.timescale)) < u64::from(init.sample_rate)) {
                            return Err(CoreError::Unsupported);
                        }
                        true
                    };
                    extents.push((offset, finish));
                    samples.push(ParsedSample { ordinal: samples.len() as u32, fragment: fragment as u32, run,
                        offset: offset as u64, length: u64::from(size), dts, pts, duration: i64::from(duration), flags: sf,
                        independent, digest: Sha256::digest(data).to_vec() });
                    dts = add(dts, i64::from(duration))?;
                    prior_end = Some(dts);
                    offset = finish;
                }
                if at != trun.end { return Err(CoreError::Extent); }
                next_offset = Some(offset);
            }
            if runs == 0 { return Err(CoreError::Unsupported); }
            implicit_base = next_offset.ok_or(CoreError::Unsupported)?;
            ends[slot] = prior_end;
        }
        if seen == 0 { return Err(CoreError::Unsupported); }
    }
    extents.sort_unstable();
    if extents.windows(2).any(|p| p[0].1 > p[1].0) { return Err(CoreError::Extent); }
    tracks.iter().zip(queues).zip(indices).map(|((init, samples), sidx_index)| {
        let earliest_dts = samples.iter().map(|s| s.dts).min().ok_or(CoreError::Unsupported)?;
        let earliest_pts = samples.iter().map(|s| s.pts).min().ok_or(CoreError::Unsupported)?;
        let decode_anchor = RationalTime { ticks: earliest_dts, scale: init.timescale, epoch: 0 };
        let anchor = RationalTime { ticks: earliest_pts, scale: init.timescale, epoch: 0 };
        // A muxed sidx can be on the edited movie axis. Presentation is
        // mapped from tfdt/cto and the per-track edit, never from this hint.
        let index = if let Some(index) = sidx_index.filter(|_| tracks.len() == 1) {
            // SIDX may use the edited presentation timeline. Only accept a
            // second interpretation when justified by this track's init.
            let in_range = |t| -> Result<bool, CoreError> {
                Ok(compare_time(t, decode_anchor)? >= 0 && compare_time(t, anchor)? <= 0)
            };
            if in_range(index)? { index } else {
                let edit = split_edit.ok_or(CoreError::InvalidTime)?;
                // Quantize the declared delay once to SIDX ticks, not the sample clock.
                let ticks = (i128::from(edit.ticks) * i128::from(index.scale)
                    + i128::from(edit.scale) / 2) / i128::from(edit.scale);
                let ticks = i64::try_from(ticks).map_err(|_| CoreError::Overflow)?;
                let raw = RationalTime { ticks: index.ticks.checked_sub(ticks).ok_or(CoreError::Overflow)?, ..index };
                if !in_range(raw)? { return Err(CoreError::InvalidTime); }
                raw
            }
        } else {
            anchor
        };
        Ok(ParsedUnit { samples, fragments: moofs.len() as u32, anchor, index })
    }).collect()
}

pub(crate) fn dynamic_range_from_transfer(transfer: u16) -> VideoDynamicRange {
    match transfer {
        16 => VideoDynamicRange::Hdr10, // SMPTE ST 2084 (PQ)
        18 => VideoDynamicRange::Hlg,   // ARIB STD-B67 (HLG)
        _ => VideoDynamicRange::Sdr,
    }
}

fn extract_video_color_info(
    bytes: &[u8],
    ext: &[BoxRange],
    is_hevc: bool,
    is_dv: bool,
    config: &[u8],
) -> Option<VideoColorInfo> {
    let mut primaries: Option<u16> = None;
    let mut transfer: Option<u16> = None;
    let mut matrix: Option<u16> = None;
    let mut full_range = false;
    let mut explicit_range = false;

    if let Some(colr) = ext.iter().find(|b| b.kind == *b"colr") {
        let p = &bytes[colr.payload..colr.end];
        explicit_range = p.len() >= 11 && &p[0..4] == b"nclx";
        if explicit_range || (p.len() >= 10 && &p[..4] == b"nclc") {
            primaries = Some(u16::from_be_bytes([p[4], p[5]]));
            transfer = Some(u16::from_be_bytes([p[6], p[7]]));
            matrix = Some(u16::from_be_bytes([p[8], p[9]]));
            full_range = explicit_range && (p[10] & 0x80) != 0;
        }
    }

    let mastering_display = ext.iter().find(|b| b.kind == *b"mdcv").and_then(|b| {
        let p = &bytes[b.payload..b.end];
        crate::video_color::mastering(p)
    });
    let content_light_level = ext.iter().find(|b| b.kind == *b"clli").and_then(|b| {
        let p = &bytes[b.payload..b.end];
        crate::video_color::light(p)
    });

    // Dolby Vision Configuration Box (dvcC / dvvC, >= 4 bytes; profile in byte[2] >> 1 & 0x7f).
    let dolby_vision_config = ext
        .iter()
        .find(|b| b.kind == *b"dvcC" || b.kind == *b"dvvC")
        .and_then(|b| {
            let p = &bytes[b.payload..b.end];
            if p.len() >= 5 && p.len() <= 64 { Some(p.to_vec()) } else { None }
        });
    let dolby_vision_profile = dolby_vision_config
        .as_ref()
        .map(|p| p[2] >> 1);

    let unspecified = |value: Option<u16>| matches!(value, None | Some(0 | 2));
    if !explicit_range || unspecified(primaries) || unspecified(transfer) || unspecified(matrix) {
        let codec = if is_hevc { MediaCodec::Hevc } else { MediaCodec::H264 };
        if let Ok((_,_,Some(vui))) = crate::ts::video_geometry(codec,config) {
            if unspecified(primaries) { primaries = Some(vui.primaries); }
            if unspecified(transfer) { transfer = Some(vui.transfer); }
            if unspecified(matrix) { matrix = Some(vui.matrix); }
            if !explicit_range { full_range = vui.full_range; }
        }
    }
    if let Some(dv) = &dolby_vision_config {
        // Only profile 8 has a backwards-compatible base layer.
        let base = match (dv[2] >> 1, dv[4] >> 4) {
            (8,1) => Some((9,16,9)), (8,2) => Some((1,1,1)), (8,4) => Some((9,18,9)),
            _ => None,
        };
        if let Some((p,t,m)) = base {
            if transfer.is_some_and(|v| v != 2 && v != t) && !(t == 1 && matches!(transfer,Some(6|13|14|15))) {
                return None;
            }
            primaries = Some(primaries.filter(|v| *v != 2).unwrap_or(p));
            transfer = Some(t);
            matrix = Some(matrix.filter(|v| *v != 2).unwrap_or(m));
        }
    }
    let has_dv = is_dv || dolby_vision_config.is_some();
    if transfer.is_none() && !has_dv { return None; }
    let t = transfer.unwrap_or(2);
    let p = primaries.unwrap_or(2);
    let m = matrix.unwrap_or(2);
    let mastering_display = mastering_display.filter(|_| t == 16);
    let content_light_level = content_light_level.filter(|_| t == 16);
    Some(VideoColorInfo {
        dynamic_range: if has_dv { VideoDynamicRange::DolbyVision } else { dynamic_range_from_transfer(t) },
        primaries: p,
        transfer: t,
        matrix: m,
        full_range,
        mastering_display,
        content_light_level,
        dolby_vision_profile,
        dolby_vision_config,
    })
}

#[test]
fn single_traf_implicit_base_still_requires_a_valid_media_extent() {
    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let size = (body.len() as u32 + 8).to_be_bytes();
        [size.as_slice(), kind, body].concat()
    }
    let init = MediaInitialization {
        track_id: 1, kind: MediaKind::Audio, codec: MediaCodec::Aac, timescale: 48000,
        digest: vec![], configuration_digest: vec![], configuration: vec![],
        width: 0, height: 0, sample_rate: 48000, channels: 2, nal_length_bytes: 0,
        default_duration: 0, default_size: 1, default_flags: 0, color_info: None,
    };
    let fragment = |flags: u32, offset: u32, duplicate: bool| {
        let tfhd = mp4_box(b"tfhd", &[flags, 1, 1024].map(u32::to_be_bytes).concat());
        let tfdt = mp4_box(b"tfdt", &[0; 8]);
        let trun = mp4_box(b"trun", &[1, 1, offset].map(u32::to_be_bytes).concat());
        let traf = mp4_box(b"traf", &[tfhd, tfdt, trun].concat());
        let tracks = if duplicate { traf.repeat(2) } else { traf };
        let bytes = [mp4_box(b"free", &[]), mp4_box(b"moof", &tracks), mp4_box(b"mdat", &[42])].concat();
        unit(&bytes, 1024, &init, &|| false)
    };
    // A leading free box makes the moof base distinct from the resource start.
    for flags in [8, 0x020008] {
        let parsed = fragment(flags, 80, false).unwrap();
        assert_eq!(parsed.samples[0].offset, 88);
    }
    assert!(matches!(fragment(8, 79, false), Err(CoreError::Extent)));
    assert!(matches!(fragment(8, 144, true), Err(CoreError::Unsupported)));
}

#[test]
fn av1_vp9_and_opus_fmp4_units_parse_cleanly() {
    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let size = (body.len() as u32 + 8).to_be_bytes();
        [size.as_slice(), kind, body].concat()
    }
    let test_unit = |init: MediaInitialization, duration: u32, sample_flags: u32| {
        let tfhd = mp4_box(b"tfhd", &[0x020008u32, 1, duration].map(u32::to_be_bytes).concat());
        let tfdt = mp4_box(b"tfdt", &[0; 8]);
        let trun = mp4_box(b"trun", &[0x0401u32, 1, 84, sample_flags].map(u32::to_be_bytes).concat());
        let traf = mp4_box(b"traf", &[tfhd, tfdt, trun].concat());
        let bytes = [mp4_box(b"moof", &traf), mp4_box(b"mdat", &[0x12, 0x34, 0x56, 0x78])].concat();
        unit(&bytes, 1024, &init, &|| false).unwrap()
    };
    let av1_init = MediaInitialization {
        track_id: 1, kind: MediaKind::Video, codec: MediaCodec::Av1, timescale: 90000,
        digest: vec![], configuration_digest: vec![], configuration: vec![0x81, 0x04, 0x0c, 0x00],
        width: 1920, height: 1080, sample_rate: 0, channels: 0, nal_length_bytes: 0,
        default_duration: 0, default_size: 4, default_flags: 0, color_info: None,
    };
    let av1_parsed = test_unit(av1_init, 3000, 0x0200_0000);
    assert!(av1_parsed.samples[0].independent);

    let vp9_init = MediaInitialization {
        track_id: 1, kind: MediaKind::Video, codec: MediaCodec::Vp9, timescale: 90000,
        digest: vec![], configuration_digest: vec![], configuration: vec![1, 0, 0, 0, 0, 10, 0x80, 1, 1, 1, 0, 0],
        width: 1920, height: 1080, sample_rate: 0, channels: 0, nal_length_bytes: 0,
        default_duration: 0, default_size: 4, default_flags: 0, color_info: None,
    };
    let vp9_parsed = test_unit(vp9_init, 3000, 0x0101_0000);
    assert!(!vp9_parsed.samples[0].independent);

    let opus_init = MediaInitialization {
        track_id: 1, kind: MediaKind::Audio, codec: MediaCodec::Opus, timescale: 48000,
        digest: vec![], configuration_digest: vec![], configuration: vec![0, 2, 0x01, 0x38, 0, 0, 0xbb, 0x80, 0, 0, 0],
        width: 0, height: 0, sample_rate: 48000, channels: 2, nal_length_bytes: 0,
        default_duration: 0, default_size: 4, default_flags: 0, color_info: None,
    };
    let opus_parsed = test_unit(opus_init, 960, 0x0200_0000);
    assert!(opus_parsed.samples[0].independent);
}

#[test]
fn real_muxed_hls_with_dual_sidx() {
    let dir = std::env::temp_dir().join(format!("tve-fragments-{}-{}", std::process::id(), clock_now_ns()));
    std::fs::create_dir(&dir).unwrap();
    let media = std::process::Command::new("ffmpeg").current_dir(&dir).args([
        "-v","error","-f","lavfi","-i","testsrc2=size=160x96:rate=25","-f","lavfi","-i","sine=sample_rate=48000",
        "-t","3","-c:v","libx264","-g","25","-c:a","aac","-hls_time","1","-hls_playlist_type","vod",
        "-hls_segment_type","fmp4","index.m3u8"]).status().unwrap();
    assert!(media.success());
    let init = std::fs::read(dir.join("init.mp4")).unwrap();
    let chunks: Vec<_> = (0..3).map(|i| std::fs::read(dir.join(format!("index{i}.m4s"))).unwrap()).collect();
    std::fs::remove_dir_all(dir).unwrap();
    let (pair, edits) = paired_init(&init, &|| false).unwrap();
    assert_eq!(pair[0].kind, MediaKind::Video);
    assert_eq!(pair[1].kind, MediaKind::Audio);
    let mut prior = None;
    for chunk in chunks {
        let tracks = paired_unit(&chunk, 0, &pair, &|| false).unwrap();
        let video = tracks.video.unwrap();
        let audio = tracks.audio.unwrap();
        let v = crate::time::map_programme(video.anchor, edits[0]).unwrap();
        let a = crate::time::map_programme(audio.anchor, edits[1]).unwrap();
        let delta = crate::time::subtract(a, v).unwrap();
        assert!(delta.ticks.unsigned_abs() * 10 < u64::from(delta.scale));
        if let Some(end) = prior { assert_eq!(audio.samples[0].dts, end); }
        let last = audio.samples.last().unwrap();
        prior = Some(last.dts + last.duration);
    }
}

#[test]
fn split_edit_real_fragments_keep_decode_time() {
    let dir = tempfile::tempdir().unwrap();
    let ok = std::process::Command::new("ffmpeg").current_dir(dir.path())
        .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=size=160x96:rate=25",
               "-t", "4", "-g", "50", "-bf", "0", "-c:v", "libx264",
               "-output_ts_offset", "0.021", "-hls_time", "2", "-hls_segment_type", "fmp4", "split.m3u8"])
        .status().unwrap();
    assert!(ok.success());
    let data = std::fs::read(dir.path().join("init.mp4")).unwrap();
    let (init, edit) = split_initialization(&data, &|| false).unwrap();
    assert_eq!(edit, RationalTime { ticks: 21, scale: 1000, epoch: 0 });
    let (_, cached) = crate::cache::initialization(&data, Some((init.clone(), edit)), &|| false).unwrap();
    assert_eq!(cached, edit);
    for n in 0..2 {
        let bytes = std::fs::read(dir.path().join(format!("split{n}.m4s"))).unwrap();
        assert!(matches!(unit(&bytes, 0, &init, &|| false), Err(CoreError::InvalidTime)));
        let parsed = split_unit(&bytes, 0, &init, edit, &|| false).unwrap();
        assert_eq!(parsed.anchor.ticks, n * 2 * i64::from(init.timescale));
        assert_eq!(parsed.index, parsed.anchor);
        let wrong = RationalTime { ticks: 22, ..edit };
        assert!(matches!(split_unit(&bytes, 0, &init, wrong, &|| false), Err(CoreError::InvalidTime)));
    }
}
