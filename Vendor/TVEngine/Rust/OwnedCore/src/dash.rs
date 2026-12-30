//! Pure-Rust MPEG-DASH (ISO/IEC 23009-1) MPD parser for live & VOD fMP4 streams.
//! Zero external XML dependencies; maps DASH video + audio Representations directly
//! onto ScheduledPlaylist rows so the existing fMP4 initialization/unit pipeline runs unchanged.

use crate::*;
use sha2::{Digest, Sha256};

pub(crate) const PAGE: usize = 12;
const MPD_LIMIT: usize = 512 * 1024;

pub(crate) fn is_mpd(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(4608)].windows(5).any(|w|
        w.starts_with(b"<MPD") && (w[4].is_ascii_whitespace() || matches!(w[4], b'>' | b'/')))
}

pub(crate) struct ParsedDash {
    pub is_static: bool,
    pub duration_ms: Option<u64>,
    pub is_muxed: bool,
    pub minimum_update_ns: Option<u64>,
    pub suggested_delay_ns: Option<u64>,
    pub video: Vec<ScheduledPlaylist>,
    pub audio: Vec<ScheduledPlaylist>,
}

fn parse_dash_byte_range(raw: &str) -> Option<(u64, u64)> {
    let (s, e) = raw.trim().split_once('-')?;
    let start = s.trim().parse::<u64>().ok()?;
    let end = e.trim().parse::<u64>().ok()?;
    if end < start { return None; }
    Some((start, end.checked_sub(start)?.checked_add(1)?))
}

fn resolve_url(base: &str, relative: &str) -> Result<String, CoreError> {
    crate::source::resolve(base, relative)
}

fn xml_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn attr<'a>(tag: &'a str, name: &str) -> Option<String> {
    let mut rest = tag;
    while let Some(idx) = rest.find(name) {
        let before_ok = idx == 0 || rest.as_bytes()[idx - 1].is_ascii_whitespace();
        let after = &rest[idx + name.len()..];
        if before_ok {
            let trimmed = after.trim_start();
            if let Some(after_eq) = trimmed.strip_prefix('=') {
                let after_eq = after_eq.trim_start();
                if let Some(quote) = after_eq.bytes().next().filter(|&b| b == b'"' || b == b'\'') {
                    let inner = &after_eq[1..];
                    if let Some(end) = inner.find(quote as char) {
                        return Some(xml_unescape(&inner[..end]));
                    }
                }
            }
        }
        rest = &rest[idx + name.len()..];
    }
    None
}

fn extract_tag_text<'a>(xml: &'a str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let start = xml.find(&open)?;
    let gt = xml[start..].find('>')? + start + 1;
    let end = xml[gt..].find(&close)? + gt;
    Some(xml_unescape(xml[gt..end].trim()))
}

fn extract_blocks<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut offset = 0;
    while let Some(rel) = xml[offset..].find(&open) {
        let start = offset + rel;
        let next_ch = xml.as_bytes().get(start + open.len()).copied().unwrap_or(b' ');
        if !next_ch.is_ascii_whitespace() && next_ch != b'>' && next_ch != b'/' {
            offset = start + open.len();
            continue;
        }
        let Some(gt_rel) = xml[start..].find('>') else { break; };
        let gt_pos = start + gt_rel;
        if gt_pos > start && xml.as_bytes()[gt_pos - 1] == b'/' {
            // Self-closing tag: <Tag .../>
            out.push(&xml[start..=gt_pos]);
            offset = gt_pos + 1;
            continue;
        }
        let Some(end_rel) = xml[gt_pos + 1..].find(&close) else { break; };
        let end = gt_pos + 1 + end_rel + close.len();
        out.push(&xml[start..end]);
        offset = end;
    }
    out
}

fn extract_open_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}");
    let mut offset = 0;
    while let Some(rel) = xml[offset..].find(&open) {
        let start = offset + rel;
        let next_ch = xml.as_bytes().get(start + open.len()).copied().unwrap_or(b' ');
        if !next_ch.is_ascii_whitespace() && next_ch != b'>' && next_ch != b'/' {
            offset = start + open.len();
            continue;
        }
        let gt = xml[start..].find('>')? + start + 1;
        return Some(&xml[start..gt]);
    }
    None
}

fn expand_template(template: &str, rep_id: &str, bandwidth: u64, number: u64, time: u64) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            if let Some(rel_end) = template[i + 1..].find('$') {
                let token = &template[i + 1..i + 1 + rel_end];
                if token.is_empty() {
                    out.push('$');
                } else if token == "RepresentationID" {
                    out.push_str(rep_id);
                } else if token == "Bandwidth" {
                    out.push_str(&bandwidth.to_string());
                } else if let Some(fmt) = token.strip_prefix("Bandwidth%0").and_then(|s| s.strip_suffix('d')) {
                    let width = fmt.parse::<usize>().unwrap_or(0);
                    out.push_str(&format!("{bandwidth:0width$}"));
                } else if token == "Number" {
                    out.push_str(&number.to_string());
                } else if let Some(fmt) = token.strip_prefix("Number%0").and_then(|s| s.strip_suffix('d')) {
                    let width = fmt.parse::<usize>().unwrap_or(0);
                    out.push_str(&format!("{number:0width$}"));
                } else if token == "Time" {
                    out.push_str(&time.to_string());
                } else if let Some(fmt) = token.strip_prefix("Time%0").and_then(|s| s.strip_suffix('d')) {
                    let width = fmt.parse::<usize>().unwrap_or(0);
                    out.push_str(&format!("{time:0width$}"));
                } else {
                    out.push('$');
                    out.push_str(token);
                    out.push('$');
                }
                i += rel_end + 2;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

fn parse_timeline_segments(
    template_xml: &str,
    media_tpl: &str,
    init_url: &str,
    rep_id: &str,
    bandwidth: u64,
    base: &str,
    mpd_url: &str,
    digest: &[u8],
    timescale: u32,
    start_number: u64,
    pto: u64,
    is_static: bool,
    cursor: Option<u64>,
    span: Option<f64>,
) -> Result<Vec<ScheduledPlaylist>, CoreError> {
    let mut rows = Vec::new();
    let mut current_time = 0u64;
    let mut seg_num = start_number;
    let mut offset = 0;
    while let Some(rel) = template_xml[offset..].find("<S") {
        let start = offset + rel;
        let next_ch = template_xml.as_bytes().get(start + 2).copied().unwrap_or(b' ');
        if !next_ch.is_ascii_whitespace() && next_ch != b'>' && next_ch != b'/' {
            offset = start + 2;
            continue;
        }
        let Some(gt_rel) = template_xml[start..].find('>') else { break; };
        let s_tag = &template_xml[start..start + gt_rel + 1];
        offset = start + gt_rel + 1;

        if let Some(t_str) = attr(s_tag, "t") {
            current_time = t_str.parse::<u64>().map_err(|_| CoreError::InvalidTime)?;
        }
        let d = attr(s_tag, "d")
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or(CoreError::InvalidTime)?;
        let r = attr(s_tag, "r")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        if d == 0 || d > i64::MAX as u64 || r < -1 { return Err(CoreError::InvalidTime); }
        let count = if r < 0 {
            let next = extract_open_tag(&template_xml[offset..], "S").and_then(|tag| attr(tag,"t"))
                .and_then(|v| v.parse::<u64>().ok());
            let end = next.or_else(|| span.map(|s| (s * timescale as f64) as u64))
                .ok_or(CoreError::Unsupported)?;
            let elapsed = end.saturating_sub(current_time);
            // A wall-clock horizon is not an explicit segment boundary.
            if !is_static && next.is_none() { elapsed / d } else { elapsed.div_ceil(d) }
        } else { r as u64 + 1 };
        let live_edge = !is_static && cursor.is_none();
        let skip = if live_edge { count.saturating_sub(PAGE as u64) }
            else { cursor.unwrap_or(0).saturating_sub(seg_num).min(count) };
        current_time = current_time.checked_add(skip.checked_mul(d).ok_or(CoreError::Overflow)?).ok_or(CoreError::Overflow)?;
        seg_num = seg_num.checked_add(skip).ok_or(CoreError::Overflow)?;
        for _ in skip..count {
            if live_edge && rows.len() == PAGE { rows.remove(0); }
            if rows.len() >= PAGE { return Ok(rows); }
            if current_time > i64::MAX as u64 || seg_num > i64::MAX as u64 { return Err(CoreError::Overflow); }
            let media_rel = expand_template(media_tpl, rep_id, bandwidth, seg_num, current_time);
            let media_url = resolve_url(base, &media_rel)?;
            let pdt = RationalTime { ticks: current_time.saturating_sub(pto) as i64, scale: timescale, epoch: 0 };
            let dur = RationalTime { ticks: d as i64, scale: timescale, epoch: 0 };
            rows.push(ScheduledPlaylist {
                initialization_range: None,
                source_programme_time: Some(pdt),
                programme_time_origin: ProgrammeTimeOrigin::DashRelative,
                row: MediaPlaylist {
                url: mpd_url.to_string(),
                digest: digest.to_vec(),
                media_url,
                initialization_url: init_url.to_string(),
                sequence: seg_num as i64,
                discontinuity: 0,

                programme_date_time: pdt,
                duration: dur,
                range_start: None,
                range_length: None,
                end_list: is_static,
                key_uri: None,
                key_iv: None,
            },
            });
            current_time = current_time.saturating_add(d);
            seg_num = seg_num.saturating_add(1);
        }
    }
    Ok(rows)
}

fn has_drm_protection(xml: &str) -> bool {
    let mut offset = 0;
    while let Some(rel) = xml[offset..].find("<ContentProtection") {
        let start = offset + rel;
        let Some(gt) = xml[start..].find('>') else { break; };
        let tag = &xml[start..start + gt + 1];
        offset = start + gt + 1;
        let scheme = attr(tag, "schemeIdUri").unwrap_or_default().to_ascii_lowercase();
        let value = attr(tag, "value").unwrap_or_default().to_ascii_lowercase();
        if scheme.contains("mp4protection") || value == "cenc" || value == "cbcs"
            || scheme.contains("edef8ba9-79d6-4ace-a3c8-27dcd51d21ed") // Widevine
            || scheme.contains("9a04f079-9840-4286-ab92-e65be0885f95") // PlayReady
            || scheme.contains("94ce86fb-07ff-4f43-adb8-93d2fa968ca2") // FairPlay
            || scheme.contains("1077efec-c0b2-4d02-ace3-3c1e52e2fb4b") // ClearKey
        {
            return true;
        }
    }
    false
}

fn is_supported_video_codec(codecs: &str) -> bool {
    codecs.is_empty() || codecs.split(',').any(|c| {
        let c = c.trim().to_ascii_lowercase();
        c.starts_with("avc1") || c.starts_with("avc3") || c.starts_with("hvc1")
            || c.starts_with("hev1") || c.starts_with("dvh1") || c.starts_with("dvhe")
            || c.starts_with("av01") || c.starts_with("vp09")
    })
}

fn is_supported_audio_codec(codecs: &str) -> bool {
    codecs.is_empty() || codecs.split(',').any(|c| {
        let c = c.trim().to_ascii_lowercase();
        c.starts_with("mp4a") || c.starts_with("ac-3") || c.starts_with("ec-3")
            || c == "opus"
    })
}

fn seconds(value: &str) -> Option<f64> {
    let mut rest = value.strip_prefix('P')?;
    let mut total = 0.0;
    let (date_part, time_part) = match rest.split_once('T') {
        Some((d, t)) => (d, Some(t)),
        None => (rest, None),
    };
    if !date_part.is_empty() {
        let d = date_part.strip_suffix('D')?;
        total += d.parse::<f64>().ok()? * 86400.0;
    }
    if let Some(t) = time_part {
        rest = t;
        for (suffix, factor) in [('H', 3600.0), ('M', 60.0), ('S', 1.0)] {
            if let Some((v, tail)) = rest.split_once(suffix) {
                total += v.parse::<f64>().ok()? * factor;
                rest = tail;
            }
        }
        if !rest.is_empty() { return None; }
    } else if date_part.is_empty() {
        return None;
    }
    (total.is_finite() && total >= 0.0).then_some(total)
}

#[allow(dead_code)]
pub(crate) fn parse_mpd(bytes: &[u8], mpd_url: &str) -> Result<ParsedDash, CoreError> {
    parse_page(bytes, mpd_url, [None,None])
}

pub(crate) fn parse_page(bytes: &[u8], mpd_url: &str, after: [Option<i64>;2]) -> Result<ParsedDash, CoreError> {
    if bytes.len() > MPD_LIMIT { return Err(CoreError::Budget); }
    let xml = std::str::from_utf8(bytes).map_err(|_| CoreError::Unsupported)?;
    let mpd_open = extract_open_tag(xml, "MPD").ok_or(CoreError::Unsupported)?;
    let is_static = attr(mpd_open, "type").as_deref().unwrap_or("static") == "static";
    let digest = Sha256::digest(bytes).to_vec();

    // Optional top-level <BaseURL>
    let mut base = crate::source::url(mpd_url)?.to_string();
    if let Some(first_period_idx) = xml.find("<Period") {
        if let Some(top_base) = extract_tag_text(&xml[..first_period_idx], "BaseURL") {
            if !top_base.is_empty() {
                base = resolve_url(&base, &top_base)?;
            }
        }
    }

    let all_periods = extract_blocks(xml, "Period");
    let periods: Vec<&str> = if all_periods.is_empty() {
        vec![xml]
    } else if !is_static {
        // For dynamic multi-Period live MPDs, prefer the latest active Period first.
        let elapsed_since_avail = attr(mpd_open, "availabilityStartTime")
            .and_then(|v| crate::source::pdt(&v).ok())
            .and_then(|t| {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?;
                Some(now.as_secs_f64() - t.ticks as f64 / t.scale as f64)
            });
        let mut active: Vec<&str> = all_periods.iter().copied().filter(|p| {
            let ptag = extract_open_tag(p, "Period").unwrap_or("");
            let pstart = attr(ptag, "start").and_then(|v| seconds(&v)).unwrap_or(0.0);
            elapsed_since_avail.is_none_or(|e| pstart <= e + 1.0)
        }).collect();
        if active.is_empty() { active = all_periods; }
        active.reverse();
        active
    } else {
        all_periods
    };

    let mut video_rows: Option<Vec<ScheduledPlaylist>> = None;
    let mut audio_rows: Option<Vec<ScheduledPlaylist>> = None;

    let multi = is_static && periods.len() > 1;
    let mut pages: [Vec<ScheduledPlaylist>; 2] = Default::default();
    let mut serial = [0i64; 2];
    let mut implicit_start = 0.0;
    let mut work = 0;
    for (pi, &period) in periods.iter().enumerate() {
        let mut local_after = if multi { [None, None] } else { after };
        loop {
        work += 1;
        if work > 1024 { return Err(CoreError::Budget); }
        video_rows = None;
        audio_rows = None;
        let period_tag = extract_open_tag(period, "Period").unwrap_or("");
        let start = attr(period_tag,"start").and_then(|v| seconds(&v)).unwrap_or(implicit_start);
        let span = if is_static {
            attr(period_tag,"duration").and_then(|v| seconds(&v))
                .or_else(|| periods.get(pi+1).and_then(|p| extract_open_tag(p,"Period"))
                    .and_then(|tag| attr(tag,"start")).and_then(|v| seconds(&v)).map(|end| end-start))
                .or_else(|| attr(mpd_open,"mediaPresentationDuration").and_then(|v| seconds(&v)).map(|v| v-start))
        } else {
            attr(mpd_open,"availabilityStartTime").and_then(|v| crate::source::pdt(&v).ok()).and_then(|t| {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?;
                Some(now.as_secs_f64() - t.ticks as f64 / t.scale as f64 - start)
            })
        };
        let mut period_base = base.clone();
        if let Some(first_as) = period.find("<AdaptationSet") {
            if let Some(pb) = extract_tag_text(&period[..first_as], "BaseURL") {
                if !pb.is_empty() {
                    period_base = resolve_url(&period_base, &pb)?;
                }
            }
        }

        for aset in extract_blocks(period, "AdaptationSet") {
            let Some(as_open) = extract_open_tag(aset, "AdaptationSet") else { continue; };
            let as_header = aset.find("<Representation").map_or(aset, |idx| &aset[..idx]);
            if has_drm_protection(as_header) { continue; }
            let content_type = attr(as_open, "contentType").unwrap_or_default();
        let as_mime = attr(as_open, "mimeType").unwrap_or_default();
        let as_codecs = attr(as_open, "codecs").unwrap_or_default();

        let kind = if content_type == "video" || as_mime.starts_with("video/") {
            MediaKind::Video
        } else if content_type == "audio" || as_mime.starts_with("audio/") {
            MediaKind::Audio
        } else {
            continue;
        };
        if (kind == MediaKind::Video && video_rows.is_some())
            || (kind == MediaKind::Audio && audio_rows.is_some())
        {
            continue;
        }

        // Include the last committed segment so an unchanged MPD remains a valid page.
        let cursor = local_after[if kind == MediaKind::Video { 0 } else { 1 }].map(|n| n as u64);
        let as_template = extract_blocks(aset, "SegmentTemplate")
            .into_iter()
            .next()
            .or_else(|| extract_open_tag(aset, "SegmentTemplate"));

        // Sort Representations deterministically: highest bandwidth for video; AAC-preferred then highest bandwidth for audio.
        let mut reps: Vec<(usize, u8, u64, &str)> = extract_blocks(aset, "Representation")
            .into_iter()
            .enumerate()
            .map(|(idx, rep)| {
                let open = extract_open_tag(rep, "Representation").unwrap_or("");
                let bw = attr(open, "bandwidth").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                let codecs = attr(open, "codecs").unwrap_or_else(|| as_codecs.clone()).to_ascii_lowercase();
                let pref = if kind == MediaKind::Audio && (codecs.is_empty() || codecs.contains("mp4a")) { 1 } else { 0 };
                (idx, pref, bw, rep)
            })
            .collect();
        reps.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)).then_with(|| a.0.cmp(&b.0)));

        for (_, _, _, rep) in reps {
            if has_drm_protection(rep) { continue; }
            let Some(rep_open) = extract_open_tag(rep, "Representation") else { continue; };
            let rep_id = attr(rep_open, "id").unwrap_or_else(|| "0".to_string());
            let bandwidth = attr(rep_open, "bandwidth").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let codecs = attr(rep_open, "codecs").unwrap_or_else(|| as_codecs.clone());
            let supported = match kind {
                MediaKind::Video => is_supported_video_codec(&codecs),
                MediaKind::Audio => is_supported_audio_codec(&codecs),
            };
            if !supported { continue; }

            let rep_base = if let Some(rb) = extract_tag_text(rep, "BaseURL") {
                if !rb.is_empty() { resolve_url(&period_base, &rb)? } else { period_base.clone() }
            } else {
                period_base.clone()
            };

            // 1. Try <SegmentTemplate> (Representation-level overrides AdaptationSet-level)
            let tpl_block = extract_blocks(rep, "SegmentTemplate")
                .into_iter()
                .next()
                .or_else(|| extract_open_tag(rep, "SegmentTemplate"))
                .or(as_template);

            if let Some(tpl) = tpl_block {
                let Some(tpl_open) = extract_open_tag(tpl, "SegmentTemplate") else { continue; };
                let Some(init_tpl) = attr(tpl_open, "initialization") else { continue; };
                let Some(media_tpl) = attr(tpl_open, "media") else { continue; };
                let timescale = attr(tpl_open, "timescale")
                    .and_then(|v| v.parse::<u32>().ok())
                    .filter(|&v| v > 0)
                    .unwrap_or(1);
                let start_number = attr(tpl_open, "startNumber")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(1);
                let pto = attr(tpl_open, "presentationTimeOffset")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0);
                let init_url = resolve_url(&rep_base, &expand_template(&init_tpl, &rep_id, bandwidth, start_number, 0))?;

                let rows = if tpl.contains("<SegmentTimeline") {
                    parse_timeline_segments(
                        tpl, &media_tpl, &init_url, &rep_id, bandwidth, &rep_base, mpd_url, &digest,
                        timescale, start_number, pto, is_static, cursor, span,
                    )?
                } else if let Some(dur) = attr(tpl_open, "duration").and_then(|v| v.parse::<u64>().ok()).filter(|&d| d > 0) {
                    let mut out = Vec::new();
                    if dur > i64::MAX as u64 { return Err(CoreError::Overflow); }
                    let count = span.map(|s| {
                        let n = s * timescale as f64 / dur as f64;
                        if is_static { n.ceil() as u64 } else { n.floor() as u64 }
                    }).ok_or(CoreError::Unsupported)?;
                    let first = cursor.map(|n| n.saturating_sub(start_number))
                        .unwrap_or_else(|| if is_static { 0 } else { count.saturating_sub(PAGE as u64) });
                    for idx in first..count.min(first.saturating_add(PAGE as u64)) {
                        let num = start_number.checked_add(idx).ok_or(CoreError::Overflow)?;
                        if num > i64::MAX as u64 || idx > i64::MAX as u64 / dur { return Err(CoreError::Overflow); }
                        let media_rel = expand_template(&media_tpl, &rep_id, bandwidth, num, idx * dur);
                        let media_url = resolve_url(&rep_base, &media_rel)?;
                        let pdt_ticks = (idx * dur).saturating_sub(pto) as i64;
                        out.push(ScheduledPlaylist {
                            initialization_range: None,
                            source_programme_time: Some(RationalTime { ticks: pdt_ticks, scale: timescale, epoch: 0 }),
                            programme_time_origin: ProgrammeTimeOrigin::DashRelative,
                            row: MediaPlaylist {
                                url: mpd_url.to_string(),
                                digest: digest.clone(),
                                media_url,
                                initialization_url: init_url.clone(),
                                sequence: num as i64,
                                discontinuity: 0,
                                programme_date_time: RationalTime { ticks: pdt_ticks, scale: timescale, epoch: 0 },
                                duration: RationalTime { ticks: dur as i64, scale: timescale, epoch: 0 },
                                range_start: None,
                                range_length: None,
                                end_list: is_static,
                                key_uri: None,
                                key_iv: None,
                            },
                        });
                    }
                    out
                } else {
                    continue;
                };

                if !rows.is_empty() || cursor.is_some() {
                    if kind == MediaKind::Video { video_rows = Some(rows); } else { audio_rows = Some(rows); }
                    break;
                }
            }

            // 2. Fallback: <SegmentList> (supports both discrete URLs and byte-range mediaRange/range)
            if let Some(list_block) = extract_blocks(rep, "SegmentList").into_iter().next() {
                let Some(list_open) = extract_open_tag(list_block, "SegmentList") else { continue; };
                let Some(init_tag) = extract_open_tag(list_block, "Initialization") else { continue; };
                let init_range = attr(init_tag, "range").and_then(|v| parse_dash_byte_range(&v));
                let init_url = match attr(init_tag, "sourceURL") {
                    Some(rel) if !rel.is_empty() => resolve_url(&rep_base, &rel)?,
                    _ if init_range.is_some() => rep_base.clone(),
                    _ => continue,
                };
                let timescale = attr(list_open, "timescale").and_then(|v| v.parse::<u32>().ok()).filter(|&v| v > 0).unwrap_or(1);
                let list_pto = attr(list_open, "presentationTimeOffset").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
                let duration = attr(list_open, "duration").and_then(|v| v.parse::<i64>().ok()).filter(|&d| d > 0).unwrap_or(4);
                let mut rows = Vec::new();
                let first = attr(list_open,"startNumber").and_then(|v| v.parse::<u64>().ok()).unwrap_or(1);
                let mut index = 0u64;
                let mut offset = 0;
                while let Some(rel) = list_block[offset..].find("<SegmentURL") {
                    let start = offset + rel;
                    let Some(gt_rel) = list_block[start..].find('>') else { break; };
                    let tag = &list_block[start..start + gt_rel + 1];
                    offset = start + gt_rel + 1;
                    let seg_range = attr(tag, "mediaRange").and_then(|v| parse_dash_byte_range(&v));
                    let media_url = match attr(tag, "media") {
                        Some(media_rel) if !media_rel.is_empty() => resolve_url(&rep_base, &media_rel)?,
                        _ if seg_range.is_some() => rep_base.clone(),
                        _ => continue,
                    };
                    let idx = index as i64;
                    let number = first.checked_add(index).ok_or(CoreError::Overflow)?;
                    index += 1;
                    if number < cursor.unwrap_or(0) { continue; }
                    if number > i64::MAX as u64 { return Err(CoreError::Overflow); }
                    if !is_static && cursor.is_none() && rows.len() == PAGE { rows.remove(0); }
                    rows.push(ScheduledPlaylist {
                        initialization_range: init_range,
                        source_programme_time: Some(RationalTime { ticks: idx.checked_mul(duration).and_then(|v| v.checked_sub(list_pto)).ok_or(CoreError::Overflow)?, scale: timescale, epoch: 0 }),
                        programme_time_origin: ProgrammeTimeOrigin::DashRelative,
                        row: MediaPlaylist {
                            url: mpd_url.to_string(),
                            digest: digest.clone(),
                            media_url,
                            initialization_url: init_url.clone(),
                            sequence: number as i64,
                            discontinuity: 0,
                            programme_date_time: RationalTime { ticks: idx.checked_mul(duration).and_then(|v| v.checked_sub(list_pto)).ok_or(CoreError::Overflow)?, scale: timescale, epoch: 0 },
                            duration: RationalTime { ticks: duration, scale: timescale, epoch: 0 },
                            range_start: seg_range.map(|(s, _)| s),
                            range_length: seg_range.map(|(_, l)| l),
                            end_list: is_static,
                            key_uri: None,
                            key_iv: None,
                        },
                    });
                    if (is_static || cursor.is_some()) && rows.len() >= PAGE { break; }
                }
                if !rows.is_empty() || cursor.is_some() {
                    if kind == MediaKind::Video { video_rows = Some(rows); } else { audio_rows = Some(rows); }
                    break;
                }
            }

            // 3. Fallback: <SegmentBase> (single-file Byte-Range DASH VOD)
            if is_static && cursor.is_none() {
                if let Some(sb_block) = extract_blocks(rep, "SegmentBase").into_iter().next() {
                    let Some(init_tag) = extract_open_tag(sb_block, "Initialization") else { continue; };
                    let init_range = attr(init_tag, "range").and_then(|v| parse_dash_byte_range(&v));
                    let init_url = match attr(init_tag, "sourceURL") {
                        Some(rel) if !rel.is_empty() => resolve_url(&rep_base, &rel)?,
                        _ => rep_base.clone(),
                    };
                    if init_range.is_none() && init_url == rep_base { continue; }
                    let dur_ticks = span.map(|s| (s * 1000.0).ceil() as i64).filter(|&d| d > 0).unwrap_or(10_000);
                    let row = ScheduledPlaylist {
                        initialization_range: init_range,
                        source_programme_time: Some(RationalTime { ticks: 0, scale: 1000, epoch: 0 }),
                        programme_time_origin: ProgrammeTimeOrigin::DashRelative,
                        row: MediaPlaylist {
                            url: mpd_url.to_string(),
                            digest: digest.clone(),
                            media_url: rep_base.clone(),
                            initialization_url: init_url,
                            sequence: 1,
                            discontinuity: 0,
                            programme_date_time: RationalTime { ticks: 0, scale: 1000, epoch: 0 },
                            duration: RationalTime { ticks: dur_ticks, scale: 1000, epoch: 0 },
                            range_start: None,
                            range_length: None,
                            end_list: true,
                            key_uri: None,
                            key_iv: None,
                        },
                    };
                    if kind == MediaKind::Video { video_rows = Some(vec![row]); } else { audio_rows = Some(vec![row]); }
                    break;
                }
            }
        }
    }
        if !multi { break; }
        let mut more = false;
        for (n, rows) in [video_rows.take(), audio_rows.take()].into_iter().enumerate() {
            if pages[n].len() >= PAGE { continue; }
            let Some(rows) = rows else { continue; };
            more |= rows.len() == PAGE;
            for mut row in rows {
                local_after[n] = Some(row.sequence.checked_add(1).ok_or(CoreError::Overflow)?);
                serial[n] += 1;
                if serial[n] < after[n].unwrap_or(0) { continue; }
                // Keep the original URL numbering and map Period-local time to MPD time.
                row.sequence = serial[n];
                let offset = (start * f64::from(row.programme_date_time.scale)).round() as i64;
                row.programme_date_time.ticks = row.programme_date_time.ticks.checked_add(offset).ok_or(CoreError::Overflow)?;
                row.source_programme_time = Some(row.programme_date_time);
                pages[n].push(row);
                if pages[n].len() == PAGE { break; }
            }
        }
        if !more || pages.iter().all(|p| p.len() == PAGE) {
            implicit_start = start + span.unwrap_or_default();
            break;
        }
        }
        if (!multi && video_rows.is_some()) || pages.iter().all(|p| p.len() == PAGE) { break; }
    }
    if multi {
        let [video, audio] = pages;
        video_rows = (!video.is_empty()).then_some(video);
        audio_rows = (!audio.is_empty()).then_some(audio);
    }

    let timing = |name| attr(mpd_open, name).and_then(|v| seconds(&v))
        .map(|seconds| (seconds * 1_000_000_000.0) as u64);
    let is_muxed = video_rows.is_some() && audio_rows.is_none() && after[1].is_none();
    Ok(ParsedDash {
        duration_ms: timing("mediaPresentationDuration").map(|n| n / 1_000_000),
        is_static,
        is_muxed,
        minimum_update_ns: timing("minimumUpdatePeriod"),
        suggested_delay_ns: timing("suggestedPresentationDelay"),
        video: if after[0].is_some() && !is_static { video_rows.unwrap_or_default() } else { video_rows.ok_or(CoreError::Unsupported)? },
        audio: if is_muxed || (after[1].is_some() && !is_static) { audio_rows.unwrap_or_default() } else { audio_rows.ok_or(CoreError::Unsupported)? },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_duration_supports_days_and_bandwidth_template() {
        assert_eq!(seconds("P0DT1H30M0S"), Some(5400.0));
        assert_eq!(seconds("P1DT0H0M10.5S"), Some(86410.5));
        assert_eq!(seconds("P2D"), Some(172800.0));
        assert_eq!(seconds("PT4S"), Some(4.0));
        assert_eq!(
            expand_template("seg-$RepresentationID$-$Bandwidth$-$Number%04d$.m4s", "v1", 3500000, 7, 0),
            "seg-v1-3500000-0007.m4s"
        );
        assert!(is_supported_video_codec("AVC1.640028"));
        assert!(is_supported_audio_codec("MP4A.40.2"));
    }
}
