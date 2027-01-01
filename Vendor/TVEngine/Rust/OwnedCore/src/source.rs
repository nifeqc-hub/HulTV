//! Bounded HLS semantics and exact civil-time parsing. Performs no IO.
use crate::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use url::Url;

pub(crate) const PLAYLIST_LIMIT: usize = 256 * 1024;
const LIVE_SEGMENT_LIMIT: usize = 64;
const VOD_SEGMENT_LIMIT: usize = 4096;
// Keep the transient VOD index within the media parser's reservation.
const PLAYLIST_INDEX_LIMIT: usize = 1024 * 1024;
const URL_LIMIT: usize = 8192;

pub(crate) fn url(value: &str) -> Result<Url, CoreError> {
    if value.len() > URL_LIMIT { return Err(CoreError::Budget); }
    let u = Url::parse(value).map_err(|_| CoreError::InvalidIdentity)?;
    if !u.username().is_empty() || u.password().is_some() || u.fragment().is_some() {
        return Err(CoreError::Unsupported);
    }
    if u.scheme() == "file" {
        let host_ok = matches!(u.host_str(), None | Some("") | Some("localhost"));
        let raw_has_dotdot = value.split(['/', '\\']).any(|s| s == ".." || s.eq_ignore_ascii_case("%2e%2e"));
        let path_ok = !raw_has_dotdot && u.path().starts_with('/') && u.path().len() > 1;
        if !host_ok || !path_ok { return Err(CoreError::Unsupported); }
        return Ok(u);
    }
    if !matches!(u.scheme(), "http" | "https" | "udp" | "rtp" | "rtsp" | "rtmp") || u.host_str().is_none() {
        return Err(CoreError::Unsupported);
    }
    Ok(u)
}
pub(crate) fn resolve(base: &str, relative: &str) -> Result<String, CoreError> {
    if relative.len() > URL_LIMIT { return Err(CoreError::Budget); }
    let parent = url(base)?;
    let joined = parent.join(relative).map_err(|_| CoreError::InvalidIdentity)?;
    match (parent.scheme(), joined.scheme()) {
        ("http" | "https", "http" | "https") => {},
        ("file", "file") if joined.path().starts_with(parent.join(".").map_err(|_| CoreError::InvalidIdentity)?.path()) => {},
        _ => return Err(CoreError::Unsupported),
    }
    Ok(url(joined.as_str())?.to_string())
}
pub(crate) fn same_origin(a: &str, b: &str) -> Result<bool, CoreError> {
    let a = url(a)?;
    let b = url(b)?;
    if a.scheme() == "file" && b.scheme() == "file" { return Ok(true); }
    Ok(a.scheme() == b.scheme() && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default())
}
pub(crate) fn redirect_allowed(from: &str, to: &str) -> Result<bool, CoreError> {
    let from_u = url(from)?;
    let to_u = url(to)?;
    // Allow same-scheme redirects, HTTP(S) <-> HTTP(S), and HTTP(S) -> RTSP (IPTV proxy handoff).
    // Block remote -> file://, file:// -> remote, and HTTP(S) -> RTMP/UDP/RTP redirects.
    // Sensitive headers (Authorization/Cookie/Referer) are stripped on cross-origin redirects by transport.
    if to_u.scheme() == from_u.scheme() { return Ok(true); }
    if matches!(from_u.scheme(), "http" | "https") && matches!(to_u.scheme(), "http" | "https" | "rtsp") {
        return Ok(true);
    }
    Ok(false)
}
fn number(s: &str) -> Result<i64, CoreError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) { return Err(CoreError::InvalidTime); }
    s.parse().map_err(|_| CoreError::Overflow)
}
pub(crate) fn decimal(s: &str) -> Result<RationalTime, CoreError> {
    let (whole, fraction) = s.split_once('.').unwrap_or((s, ""));
    if fraction.len() > 9 || (s.contains('.') && fraction.is_empty()) { return Err(CoreError::InvalidTime); }
    let scale = 10u32.pow(fraction.len() as u32);
    let n = i128::from(number(whole)?) * i128::from(scale)
        + if fraction.is_empty() { 0 } else { i128::from(number(fraction)?) };
    crate::time::from_ratio(n, u128::from(scale), 0)
}

#[uniffi::export]
pub fn parse_programme_date_time(token: String) -> Result<RationalTime, CoreError> {
    // The public timestamp contract is strict. Manifest ingestion uses pdt
    // directly so common broadcast spelling variants remain playable.
    boundary(|| {
        if token.as_bytes().get(10) != Some(&b'T') || token.trim() != token
            || !(token.ends_with('Z') || token.get(19..).is_some_and(|s| s.contains(['+', '-']))) {
            return Err(CoreError::InvalidTime);
        }
        pdt(&token)
    })
}
pub(crate) fn pdt(s: &str) -> Result<RationalTime, CoreError> {
    let s = s.trim();
    let b = s.as_bytes();
    if !s.is_ascii() || !(19..=35).contains(&b.len()) || b[4] != b'-' || b[7] != b'-'
        || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':' {
        return Err(CoreError::InvalidTime);
    }
    let year = number(&s[0..4])?;
    let month = number(&s[5..7])?;
    let day = number(&s[8..10])?;
    let hour = number(&s[11..13])?;
    let minute = number(&s[14..16])?;
    let second = number(&s[17..19])?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) || day < 1
        || day > days[(month - 1) as usize] || hour > 23 || minute > 59 || second > 59 {
        return Err(CoreError::InvalidTime);
    }
    let mut at = 19;
    let mut fraction = 0i128;
    let mut scale = 1u128;
    if b.get(at) == Some(&b'.') {
        at += 1;
        let start = at;
        while at < b.len() && b[at].is_ascii_digit() { at += 1; }
        if at == start || at - start > 9 { return Err(CoreError::InvalidTime); }
        fraction = i128::from(number(&s[start..at])?);
        scale = 10u128.pow((at - start) as u32);
    }
    let zone = match b.get(at) {
        None => 0,
        Some(b'Z' | b'z') if at + 1 == b.len() => 0,
        Some(sign @ (b'+' | b'-')) if at + 6 == b.len() && b[at + 3] == b':' => {
            let h = number(&s[at + 1..at + 3])?;
            let m = number(&s[at + 4..at + 6])?;
            if h > 14 || m > 59 || (h == 14 && m != 0) { return Err(CoreError::InvalidTime); }
            (h * 3600 + m * 60) * if *sign == b'+' { 1 } else { -1 }
        }
        Some(sign @ (b'+' | b'-')) if at + 5 == b.len() => {
            let h = number(&s[at + 1..at + 3])?;
            let m = number(&s[at + 3..at + 5])?;
            if h > 14 || m > 59 || (h == 14 && m != 0) { return Err(CoreError::InvalidTime); }
            (h * 3600 + m * 60) * if *sign == b'+' { 1 } else { -1 }
        }
        _ => return Err(CoreError::InvalidTime),
    };
    // Proleptic Gregorian civil day, March-based eras, relative to Unix epoch.
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let day_number = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    let seconds = i128::from(day_number) * 86400 + i128::from(hour * 3600 + minute * 60 + second - zone);
    crate::time::from_ratio(seconds * scale as i128 + fraction, scale, 0)
}

fn text(bytes: &[u8]) -> Result<&str, CoreError> {
    if bytes.len() > PLAYLIST_LIMIT { return Err(CoreError::Budget); }
    let s = std::str::from_utf8(bytes).map_err(|_| CoreError::Unsupported)?;
    let s = s.strip_prefix('\u{feff}').unwrap_or(s).trim_start();
    if s.lines().next().map(str::trim) != Some("#EXTM3U") { return Err(CoreError::Unsupported); }
    Ok(s)
}
fn attributes(line: &str) -> Result<BTreeMap<&str, &str>, CoreError> {
    let mut rest = line.split_once(':').ok_or(CoreError::Unsupported)?.1.trim_start();
    let mut out = BTreeMap::new();
    while !rest.is_empty() {
        if out.len() == 32 { return Err(CoreError::Budget); }
        let (raw_key, value) = rest.split_once('=').ok_or(CoreError::Unsupported)?;
        let key = raw_key.trim();
        if key.is_empty() || key.contains(',') { return Err(CoreError::Unsupported); }
        let value = value.trim_start();
        let (value, next) = if let Some(quoted) = value.strip_prefix('"') {
            let end = quoted.find('"').ok_or(CoreError::Unsupported)?;
            let next = quoted[end + 1..].trim_start();
            (&quoted[..end], if next.is_empty() { "" } else { next.strip_prefix(',').ok_or(CoreError::Unsupported)?.trim_start() })
        } else {
            let (v, tail) = value.split_once(',').unwrap_or((value, ""));
            (v.trim_end(), tail.trim_start())
        };
        if out.insert(key, value).is_some() { return Err(CoreError::Unsupported); }
        rest = next;
    }
    Ok(out)
}
#[derive(Clone, Debug)]
pub(crate) struct MasterVariant {
    pub selected: SelectedPlaylists,
    pub subtitle_group: Option<std::sync::Arc<str>>,
    pub audio_group: Option<std::sync::Arc<str>>,
    pub bandwidth: u64,
    pub peak: u64,
    pub family: u8,
    pub audio_family: u8,
    aac_lc: bool,
    pub range: u8,
    pub width: u32,
    pub height: u32,
}

fn parse_resolution(raw: Option<&&str>) -> (u32, u32) {
    let Some(res) = raw else { return (0, 0); };
    let Some((w, h)) = res.split_once('x').or_else(|| res.split_once('X')) else { return (0, 0); };
    (w.parse::<u32>().unwrap_or(0), h.parse::<u32>().unwrap_or(0))
}

pub(crate) fn master_variants(bytes: &[u8], base: &str) -> Result<Vec<MasterVariant>, CoreError> {
    let s = text(bytes)?;
    // Support direct Media Playlist URLs (no Master wrapper, contains #EXTINF directly).
    if s.lines().any(|l| l.trim().starts_with("#EXTINF:")) && !s.lines().any(|l| l.trim().starts_with("#EXT-X-STREAM-INF:")) {
        let self_url = url(base)?.to_string();
        return Ok(vec![MasterVariant {
            subtitle_group: None, audio_group: None, selected: SelectedPlaylists { video: self_url.clone(), audio: self_url },
            bandwidth: 0, peak: 0, family: 0, audio_family: 0, aac_lc: false, range: 0,
            width: 0,
            height: 0,
        }]);
    }
    let mut audio = BTreeMap::new();
    let mut audio_tracks: BTreeMap<&str, Vec<serde_json::Value>> = BTreeMap::new();
    let mut audio_budget = 32_768usize;
    // Subtitle errors must not reject a playable variant. Bound all groups together.
    let mut subtitles: BTreeMap<&str, Vec<serde_json::Value>> = BTreeMap::new();
    let mut budget = 32_768usize;
    for line in s.lines().map(str::trim).filter(|l| l.starts_with("#EXT-X-MEDIA:")) {
        let a = attributes(line)?;
        if a.get("TYPE") == Some(&"SUBTITLES") {
            let (Some(&group), Some(&name), Some(&uri)) = (a.get("GROUP-ID"), a.get("NAME"), a.get("URI")) else { continue };
            let lang = a.get("LANGUAGE").copied().unwrap_or("und");
            if name.trim().is_empty() || name.len() > 160 || lang.len() > 64 || uri.is_empty()
                || name.chars().any(char::is_control) || group.len() > 128 || budget < 80 { continue; }
            let Ok(url) = resolve(base, uri) else { continue };
            if !same_origin(base, &url).unwrap_or(false) { continue; }
            let row = serde_json::json!({"name":name,"language":lang,"url":url,"forced":a.get("FORCED")==Some(&"YES")});
            let cost = row.to_string().len()+4;
            if cost > budget { continue; }
            let list = subtitles.entry(group).or_default();
            if list.len() < 24 && !list.iter().any(|r| r["url"] == url) {
                list.push(row);
                budget -= cost;
            }
        }
        if a.get("TYPE") == Some(&"AUDIO") {
            if let Some(&group) = a.get("GROUP-ID") {
                if audio.len() >= 32 && !audio.contains_key(group) { return Err(CoreError::Budget); }
                let described = a.get("CHARACTERISTICS").is_some_and(|s| s.contains("describes-video"));
                let score = (a.get("DEFAULT") == Some(&"YES"), !described, a.get("AUTOSELECT") == Some(&"YES"));
                if audio.get(group).is_none_or(|(old, _)| score > *old) {
                    // An absent URI explicitly selects in-band audio.
                    audio.insert(group, (score, a.get("URI").copied()));
                }
                if let Some(&name) = a.get("NAME") {
                    let lang = a.get("LANGUAGE").copied().unwrap_or("und");
                    if !name.trim().is_empty() && name.len() <= 160 && lang.len() <= 64
                        && !name.chars().any(char::is_control) && group.len() <= 128 && audio_budget >= 80 {
                        let resolved = match a.get("URI").copied() {
                            Some(uri) if !uri.is_empty() => resolve(base, uri).ok()
                                .filter(|u| same_origin(base, u).unwrap_or(false)),
                            _ => Some(String::new()),
                        };
                        if let Some(url) = resolved {
                            let row = serde_json::json!({
                                "name": name,
                                "language": lang,
                                "url": url,
                                "default": a.get("DEFAULT") == Some(&"YES"),
                            });
                            let cost = row.to_string().len() + 4;
                            if cost <= audio_budget {
                                let list = audio_tracks.entry(group).or_default();
                                if list.len() < 24 && !list.iter().any(|r| r["url"] == url && r["name"] == name) {
                                    list.push(row);
                                    audio_budget -= cost;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let audio_groups: BTreeMap<_, std::sync::Arc<str>> = audio_tracks.into_iter()
        .map(|(k, v)| (k, serde_json::Value::Array(v).to_string().into())).collect();
    let subtitles: BTreeMap<_, std::sync::Arc<str>> = subtitles.into_iter()
        .map(|(k,v)| (k, serde_json::Value::Array(v).to_string().into())).collect();
    let mut preferred: Vec<MasterVariant> = Vec::new();
    let mut fallback: Vec<MasterVariant> = Vec::new();
    let mut audio_only: Vec<MasterVariant> = Vec::new();
    let mut lines = s.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if line.starts_with("#EXT-X-STREAM-INF:") {
            let a = attributes(line)?;
            let uri = loop {
                match lines.next() {
                    Some(l) if l.is_empty() || l.starts_with('#') => continue,
                    Some(l) => break l,
                    None => return Err(CoreError::Unsupported),
                }
            };
            let video_url = resolve(base, uri)?;
            let audio_url = a.get("AUDIO").and_then(|g| audio.get(*g))
                .and_then(|(_, uri)| *uri).map(|uri| resolve(base, uri)).transpose()?
                .unwrap_or_else(|| video_url.clone());
            let rate = |key: &str| a.get(key).and_then(|v| v.parse::<u64>().ok())
                .filter(|&bps| bps > 0 && bps <= 2_000_000_000);
            let peak = rate("BANDWIDTH").unwrap_or(0);
            let bandwidth = rate("AVERAGE-BANDWIDTH").unwrap_or(peak);
            let mut family = 0;
            let mut audio_family = 0;
            let codecs = a.get("CODECS").copied().unwrap_or("");
            for item in codecs.split(',').map(str::trim) {
                let prefix = item.split('.').next().unwrap_or("").to_ascii_lowercase();
                match prefix.as_str() {
                    "avc1" | "avc3" => family = 1,
                    "hvc1" | "hev1" => family = 2,
                    "dvh1" | "dvhe" => family = 3,
                    "av01" => family = 4,
                    "vp09" => family = 5,
                    "mp4a" => audio_family = 1,
                    "ac-3" => audio_family = 2,
                    "ec-3" => audio_family = 3,
                    "opus" => audio_family = 4,
                    _ => {}
                }
            }
            let range = match a.get("VIDEO-RANGE").copied() {
                Some("PQ") => 1, Some("HLG") => 2, _ => 0,
            };
            let (width, height) = parse_resolution(a.get("RESOLUTION"));
            let variant = MasterVariant {
                subtitle_group: a.get("SUBTITLES").and_then(|id| subtitles.get(id)).cloned(),
                audio_group: a.get("AUDIO").and_then(|id| audio_groups.get(id)).cloned(),
                selected: SelectedPlaylists { video: video_url, audio: audio_url },
                bandwidth, peak, family, audio_family, range,
                aac_lc: codecs.split(',').any(|codec| codec.trim().eq_ignore_ascii_case("mp4a.40.2")),
                width,
                height,
            };
            if let Some(codecs) = a.get("CODECS") {
                let has_supported_video = codecs.split(',').any(|c| {
                    let c = c.trim().to_ascii_lowercase();
                    c.starts_with("avc1") || c.starts_with("avc3") || c.starts_with("hvc1")
                        || c.starts_with("hev1") || c.starts_with("dvh1") || c.starts_with("dvhe")
                        || c.starts_with("av01") || c.starts_with("vp09")
                });
                let has_supported_audio = codecs.split(',').any(|c| {
                    let c = c.trim().to_ascii_lowercase();
                    c.starts_with("mp4a") || matches!(c.as_str(), "ac-3" | "ec-3" | "opus")
                });
                if has_supported_video && has_supported_audio {
                    preferred.push(variant);
                } else if has_supported_video {
                    fallback.push(variant);
                } else if has_supported_audio {
                    audio_only.push(variant);
                }
            } else {
                fallback.push(variant);
            }
        }
    }
    let mut chosen = if !preferred.is_empty() {
        preferred
    } else if !fallback.is_empty() {
        fallback
    } else {
        audio_only
    };
    if chosen.is_empty() { return Err(CoreError::Unsupported); }
    // Prefer highest resolution & bandwidth first; ABR can step down if network lags.
    chosen.sort_by(|a, b| (b.height, b.bandwidth).cmp(&(a.height, a.bandwidth)));
    chosen.dedup_by(|a, b| a.selected.video == b.selected.video && a.selected.audio == b.selected.audio);
    // A shared video playlist can be advertised separately for AAC-LC and
    // Dolby audio groups. Start with AAC-LC when both are offered.
    let top = &chosen[0];
    if matches!(top.audio_family, 2 | 3) && top.selected.video != top.selected.audio {
        if let Some(aac) = chosen.iter().position(|variant| {
            variant.aac_lc && variant.audio_family == 1
                && variant.selected.video == top.selected.video
                && variant.selected.audio != variant.selected.video
                && variant.family == top.family
                && variant.range == top.range
                && variant.width == top.width
                && variant.height == top.height
        }) {
            chosen[..=aac].rotate_right(1);
        }
    }
    Ok(chosen)
}

pub(crate) fn master(bytes: &[u8], base: &str) -> Result<SelectedPlaylists, CoreError> {
    Ok(master_variants(bytes, base)?.into_iter().next().ok_or(CoreError::Unsupported)?.selected)
}
fn parse_hex_iv(raw: &str) -> Result<Vec<u8>, CoreError> {
    let hex = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")).ok_or(CoreError::Unsupported)?;
    if hex.is_empty() || hex.len() > 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(CoreError::Unsupported);
    }
    let padded = format!("{hex:0>32}");
    let mut out = Vec::with_capacity(16);
    for i in (0..32).step_by(2) {
        let byte = u8::from_str_radix(&padded[i..i + 2], 16).map_err(|_| CoreError::Unsupported)?;
        out.push(byte);
    }
    Ok(out)
}

fn byte_range(length: &str, offset: &str) -> Result<(u64, u64), CoreError> {
    let length = u64::try_from(number(length)?).map_err(|_| CoreError::Extent)?;
    let start = u64::try_from(number(offset)?).map_err(|_| CoreError::Extent)?;
    if length == 0 || start.checked_add(length).is_none() { return Err(CoreError::Extent); }
    Ok((start, length))
}

pub(crate) fn playlist(bytes: &[u8], base: &str) -> Result<ScheduledPlaylist, CoreError> {
    let s = text(bytes)?;
    let mut init = None;
    let mut initialization_range = None;
    let mut media = None;
    let mut sequence = 0;
    let mut discontinuity = 0;
    let mut programme = None;
    let mut duration = None;
    let mut range = None;
    let mut end = false;
    let mut key_uri: Option<String> = None;
    let mut key_iv: Option<Vec<u8>> = None;
    let mut seen = std::collections::BTreeSet::new();
    for line in s.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let tag = line.split(':').next().unwrap_or("");
        if matches!(tag, "#EXT-X-MAP" | "#EXT-X-MEDIA-SEQUENCE" | "#EXT-X-DISCONTINUITY-SEQUENCE"
            | "#EXT-X-PROGRAM-DATE-TIME" | "#EXT-X-BYTERANGE" | "#EXTINF") && !seen.insert(tag) {
            return Err(CoreError::Unsupported);
        }
        let tail = line.split_once(':').map(|v| v.1).unwrap_or("");
        match tag {
            "#EXT-X-MEDIA-SEQUENCE" => sequence = number(tail.trim())?,
            "#EXT-X-DISCONTINUITY-SEQUENCE" => discontinuity = number(tail.trim())?,
            "#EXT-X-DISCONTINUITY" => discontinuity = discontinuity.checked_add(1).ok_or(CoreError::Overflow)?,
            "#EXT-X-MAP" => {
                let a = attributes(line)?;
                initialization_range = a.get("BYTERANGE").map(|value| {
                    let (length, offset) = value.split_once('@').unwrap_or((value, "0"));
                    byte_range(length, offset)
                }).transpose()?;
                init = Some(resolve(base, a.get("URI").ok_or(CoreError::Unsupported)?)?);
            }
            "#EXT-X-KEY" => {
                let a = attributes(line)?;
                match a.get("METHOD").copied() {
                    Some("NONE") => {
                        key_uri = None;
                        key_iv = None;
                    }
                    Some("AES-128") => {
                        let uri = a.get("URI").ok_or(CoreError::Unsupported)?;
                        key_uri = Some(resolve(base, uri)?);
                        key_iv = match a.get("IV") {
                            Some(iv_str) => Some(parse_hex_iv(iv_str)?),
                            None => None,
                        };
                    }
                    _ => return Err(CoreError::Unsupported),
                }
            }
            "#EXT-X-PROGRAM-DATE-TIME" => programme = Some(pdt(tail)?),
            "#EXT-X-BYTERANGE" => {
                let (len, start) = tail.split_once('@').ok_or(CoreError::Unsupported)?;
                range = Some(byte_range(len, start)?);
            }
            "#EXTINF" => {
                let d = decimal(tail.split(',').next().unwrap_or(""))?;
                if d.ticks <= 0 { return Err(CoreError::InvalidTime); }
                duration = Some(d);
            }
            "#EXT-X-ENDLIST" => end = true,
            "#EXT-X-PART" | "#EXT-X-PART-INF" | "#EXT-X-PRELOAD-HINT" => {}
            "#EXT-X-SKIP" => {
                let a = attributes(line)?;
                let n = number(a.get("SKIPPED-SEGMENTS").ok_or(CoreError::Unsupported)?.trim())?;
                if n <= 0 || n > 100_000 { return Err(CoreError::Unsupported); }
                sequence = sequence.checked_add(n).ok_or(CoreError::Overflow)?;
            }
            _ if !line.starts_with('#') => {
                if media.is_some() { return Err(CoreError::Unsupported); }
                media = Some(resolve(base, line)?);
            }
            _ => {}
        }
    }
    Ok(ScheduledPlaylist {
        initialization_range,
        source_programme_time: programme,
        programme_time_origin: if programme.is_some() { ProgrammeTimeOrigin::HlsDeclared }
            else { ProgrammeTimeOrigin::HlsRelative },
        row: MediaPlaylist { url: url(base)?.to_string(), digest: Sha256::digest(bytes).to_vec(),
        media_url: media.ok_or(CoreError::Unsupported)?,
        initialization_url: init.unwrap_or_default(),
        sequence, discontinuity,
        programme_date_time: programme.unwrap_or(RationalTime { ticks: 0, scale: 1, epoch: 0 }),
        duration: duration.ok_or(CoreError::InvalidTime)?, range_start: range.map(|v| v.0),
        range_length: range.map(|v| v.1), end_list: end, key_uri, key_iv } })
}

/// Build a bounded index while the scheduler retains only its playback lookahead.
pub(crate) fn hls_hints(bytes: &[u8]) -> Result<crate::media_schedule::HlsHints, CoreError> {
    let mut hints = crate::media_schedule::HlsHints::default();
    let mut first = true;
    let mut media_seq: i64 = 0;
    let mut complete_segments: i64 = 0;
    let mut trailing_parts: u32 = 0;
    for line in text(bytes)?.lines().map(str::trim) {
        if !line.is_empty() && !line.starts_with('#') {
            first = false;
            complete_segments += 1;
            trailing_parts = 0;
            continue;
        }
        if first && line.starts_with("#EXT-X-PROGRAM-DATE-TIME:") { hints.dated_from_start = true; }
        if let Some(value) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            if let Ok(seq) = value.trim().parse::<i64>() { media_seq = seq; }
        } else if line.starts_with("#EXT-X-SKIP:") {
            if let Ok(attrs) = attributes(line) {
                if let Some(n) = attrs.get("SKIPPED-SEGMENTS").and_then(|v| v.trim().parse::<i64>().ok()).filter(|&n| n > 0) {
                    complete_segments = complete_segments.saturating_add(n);
                }
            }
        } else if let Some(value) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            hints.target = decimal(value).ok().and_then(crate::media_schedule::nanos);
        } else if line.starts_with("#EXT-X-PART-INF:") {
            if let Ok(attrs) = attributes(line) {
                hints.part_target = attrs.get("PART-TARGET").and_then(|v| decimal(v).ok())
                    .and_then(crate::media_schedule::nanos);
            }
        } else if line.starts_with("#EXT-X-PART:") {
            trailing_parts = trailing_parts.saturating_add(1);
        } else if line.starts_with("#EXT-X-SERVER-CONTROL:") {
            if let Ok(attrs) = attributes(line) {
                hints.hold_back = attrs.get("HOLD-BACK").and_then(|v| decimal(v).ok())
                    .and_then(crate::media_schedule::nanos);
                hints.part_hold_back = attrs.get("PART-HOLD-BACK").and_then(|v| decimal(v).ok())
                    .and_then(crate::media_schedule::nanos);
                hints.can_block_reload = attrs.get("CAN-BLOCK-RELOAD").is_some_and(|v| *v == "YES");
                hints.can_skip = attrs.get("CAN-SKIP-UNTIL")
                    .and_then(|v| decimal(v).ok())
                    .is_some_and(|d| d.ticks > 0);
            }
        }
    }
    if hints.can_block_reload && (complete_segments > 0 || trailing_parts > 0) {
        hints.next_msn = Some(media_seq.saturating_add(complete_segments));
        if hints.part_target.is_some() {
            hints.next_part = Some(trailing_parts);
        }
    }
    Ok(hints)
}

pub(crate) fn blocking_reload_url(base: &str, hints: &crate::media_schedule::HlsHints) -> String {
    if !hints.can_block_reload { return base.to_owned(); }
    let Some(msn) = hints.next_msn else { return base.to_owned(); };
    let Ok(mut parsed) = Url::parse(base) else { return base.to_owned(); };
    if !matches!(parsed.scheme(), "http" | "https") { return base.to_owned(); }
    let preserved: Vec<(String, String)> = parsed.query_pairs()
        .filter(|(k, _)| k != "_HLS_msn" && k != "_HLS_part" && k != "_HLS_skip")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut pairs = parsed.query_pairs_mut();
        pairs.clear();
        for (k, v) in preserved { pairs.append_pair(&k, &v); }
        pairs.append_pair("_HLS_msn", &msn.to_string());
        if let Some(part) = hints.next_part {
            pairs.append_pair("_HLS_part", &part.to_string());
        }
        if hints.can_skip {
            pairs.append_pair("_HLS_skip", "YES");
        }
    }
    parsed.to_string()
}

fn is_supported_key_line(line: &str) -> bool {
    let Ok(a) = attributes(line) else { return false; };
    match a.get("METHOD").copied() {
        Some("NONE") => true,
        Some("AES-128") => {
            a.get("KEYFORMAT").copied().is_none_or(|kf| kf.eq_ignore_ascii_case("identity"))
        }
        _ => false,
    }
}

pub(crate) fn playlist_rows(bytes: &[u8], base: &str) -> Result<Vec<ScheduledPlaylist>, CoreError> {
    let source = text(bytes)?;
    let media_count = source.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).count();
    if media_count == 1 { return playlist(bytes, base).map(|v| vec![v]); }
    let ended = source.lines().any(|l| l.trim() == "#EXT-X-ENDLIST");
    if media_count == 0 || media_count > VOD_SEGMENT_LIMIT { return Err(CoreError::Unsupported); }
    // Long-window / DVR live playlists may advertise hundreds of segments;
    // advance state through the full manifest but retain only the live tail
    // within LIVE_SEGMENT_LIMIT so live memory stays strictly bounded.
    let keep_from = if ended || media_count <= LIVE_SEGMENT_LIMIT {
        0
    } else {
        media_count - LIVE_SEGMENT_LIMIT
    };
    let mut header = String::from("#EXTM3U\n");
    let digest = Sha256::digest(bytes).to_vec();
    let mut implicit_range = None;
    let mut prev_range: Option<(String, u64, u64)> = None;
    let mut current_map: Option<&str> = None;
    let mut current_key: Option<String> = None;
    let mut key_supported_for_segment = false;
    let mut row = String::new();
    let mut sequence = None;
    let mut skipped_segments: i64 = 0;
    let mut disc_seq: i64 = 0;
    let mut seen_segments: usize = 0;
    let mut rows: Vec<ScheduledPlaylist> = Vec::new();
    rows.try_reserve_exact(media_count - keep_from).map_err(|_| CoreError::Allocation)?;
    let mut index_bytes = rows.capacity() * std::mem::size_of::<ScheduledPlaylist>();
    let mut anchored = false;
    let mut relative_time = RationalTime { ticks: 0, scale: 1, epoch: 0 };
    let mut synthetic_pdt = RationalTime { ticks: 0, scale: 1, epoch: 0 };
    for line in source.lines().map(str::trim).filter(|l| !l.is_empty() && *l != "#EXTM3U") {
        if let Some(value) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            if sequence.is_some() || seen_segments > 0 { return Err(CoreError::Unsupported); }
            sequence = Some(number(value.trim())?);
        } else if let Some(value) = line.strip_prefix("#EXT-X-DISCONTINUITY-SEQUENCE:") {
            if seen_segments > 0 { return Err(CoreError::Unsupported); }
            disc_seq = number(value.trim())?;
        } else if line == "#EXT-X-DISCONTINUITY" {
            disc_seq = disc_seq.checked_add(1).ok_or(CoreError::Overflow)?;
            anchored = false;
            relative_time.ticks = 0;
            relative_time.scale = 1;
        } else if line.starts_with("#EXT-X-MAP:") {
            current_map = Some(line);
        } else if line.starts_with("#EXT-X-SKIP:") {
            if seen_segments > 0 || skipped_segments > 0 { return Err(CoreError::Unsupported); }
            let a = attributes(line)?;
            let n = number(a.get("SKIPPED-SEGMENTS").ok_or(CoreError::Unsupported)?.trim())?;
            if n <= 0 || n > 100_000 { return Err(CoreError::Unsupported); }
            skipped_segments = n;
        } else if line.starts_with("#EXT-X-PART:") || line.starts_with("#EXT-X-PRELOAD-HINT:") {
            continue;
        } else if let Some(range) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            if implicit_range.is_some() || row.contains("#EXT-X-BYTERANGE:") { return Err(CoreError::Extent); }
            if range.contains('@') {
                row.push_str(line);
                row.push('\n');
            } else {
                implicit_range = Some(number(range.trim())?);
            }
        } else if line.starts_with("#EXT-X-KEY:") {
            if is_supported_key_line(line) {
                current_key = Some(line.to_string());
                key_supported_for_segment = true;
            } else if !key_supported_for_segment {
                current_key = Some(line.to_string());
            }
        } else if line.starts_with("#EXTINF:") || line.starts_with("#EXT-X-PROGRAM-DATE-TIME:") {
            row.push_str(line); row.push('\n');
        } else if line == "#EXT-X-ENDLIST" {
        } else if line.starts_with('#') {
            if seen_segments > 0 { continue; }
            header.push_str(line); header.push('\n');
        } else {
            let msn = sequence.unwrap_or(0)
                .checked_add(skipped_segments).ok_or(CoreError::Overflow)?
                .checked_add(seen_segments as i64).ok_or(CoreError::Overflow)?;
            let has_explicit_pdt = row.contains("#EXT-X-PROGRAM-DATE-TIME:");
            if let Some(length) = implicit_range.take() {
                let (prev_url, prev_start, prev_len) = prev_range.as_ref().ok_or(CoreError::Extent)?;
                if *prev_url != resolve(base, line)? { return Err(CoreError::Extent); }
                let offset = prev_start.checked_add(*prev_len).ok_or(CoreError::Extent)?;
                row.push_str(&format!("#EXT-X-BYTERANGE:{length}@{offset}\n"));
            }
            if seen_segments < keep_from {
                let mut seg_duration = None;
                let mut seg_pdt = None;
                let mut seg_range = None;
                for rline in row.lines() {
                    if let Some(tail) = rline.strip_prefix("#EXTINF:") {
                        let d = decimal(tail.split(',').next().unwrap_or("").trim())?;
                        if d.ticks <= 0 { return Err(CoreError::InvalidTime); }
                        seg_duration = Some(d);
                    } else if let Some(tail) = rline.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
                        seg_pdt = Some(pdt(tail)?);
                    } else if let Some(tail) = rline.strip_prefix("#EXT-X-BYTERANGE:") {
                        let (len, start) = tail.split_once('@').ok_or(CoreError::Unsupported)?;
                        seg_range = Some(byte_range(len.trim(), start.trim())?);
                    }
                }
                let duration = seg_duration.ok_or(CoreError::InvalidTime)?;
                if let Some((start, len)) = seg_range {
                    prev_range = Some((resolve(base, line)?, start, len));
                } else {
                    prev_range = None;
                }
                if let Some(explicit) = seg_pdt {
                    anchored = true;
                    synthetic_pdt = map_programme(explicit, duration)?;
                } else {
                    synthetic_pdt = map_programme(synthetic_pdt, duration)?;
                }
                relative_time = map_programme(relative_time, duration)?;
            } else {
                let key_line = current_key.as_deref().map(|k| format!("{k}\n")).unwrap_or_default();
                let map = current_map.map(|v| format!("{v}\n")).unwrap_or_default();
                let document = format!("{header}{map}{key_line}#EXT-X-MEDIA-SEQUENCE:{msn}\n#EXT-X-DISCONTINUITY-SEQUENCE:{disc_seq}\n{row}{line}\n{}", if ended { "#EXT-X-ENDLIST\n" } else { "" });
                let mut parsed = playlist(document.as_bytes(), base)?;
                parsed.digest = digest.clone();
                if let (Some(start), Some(len)) = (parsed.range_start, parsed.range_length) {
                    prev_range = Some((parsed.media_url.clone(), start, len));
                } else {
                    prev_range = None;
                }
                if has_explicit_pdt {
                    anchored = true;
                    synthetic_pdt = map_programme(parsed.programme_date_time, parsed.duration)?;
                } else {
                    parsed.programme_date_time = synthetic_pdt;
                    parsed.source_programme_time = Some(if anchored { synthetic_pdt } else { relative_time });
                    if anchored { parsed.programme_time_origin = ProgrammeTimeOrigin::HlsExtrapolated; }
                    synthetic_pdt = map_programme(synthetic_pdt, parsed.duration)?;
                }
                relative_time = map_programme(relative_time, parsed.duration)?;
                index_bytes += parsed.url.capacity() + parsed.media_url.capacity()
                    + parsed.initialization_url.capacity() + parsed.digest.capacity()
                    + parsed.key_uri.as_ref().map_or(0, String::capacity)
                    + parsed.key_iv.as_ref().map_or(0, Vec::capacity);
                if index_bytes > PLAYLIST_INDEX_LIMIT { return Err(CoreError::Budget); }
                rows.push(parsed);
            }
            seen_segments += 1;
            key_supported_for_segment = false;
            row.clear();
        }
    }
    let has_dangling_segment_tag = row.lines().any(|l| !l.starts_with("#EXT-X-PROGRAM-DATE-TIME:"));
    if implicit_range.is_some() || has_dangling_segment_tag || seen_segments != media_count || rows.len() != media_count - keep_from {
        return Err(CoreError::Unsupported);
    }
    Ok(rows)
}

/// Parses a live LL-HLS playlist into sub-second `#EXT-X-PART` rows when the manifest declares
/// `#EXT-X-PART-INF` and published partial segments with at least one `INDEPENDENT=YES` entry.
/// Falls back cleanly to standard full-segment `playlist_rows` otherwise.
pub(crate) fn playlist_rows_ll_hls(bytes: &[u8], base: &str) -> Result<(Vec<ScheduledPlaylist>, crate::media_schedule::HlsHints), CoreError> {
    let mut hints = hls_hints(bytes)?;
    let source = text(bytes)?;
    let ended = source.lines().any(|l| l.trim() == "#EXT-X-ENDLIST");
    if ended || hints.part_target.is_none() || !source.lines().any(|l| l.trim().starts_with("#EXT-X-PART:")) {
        return Ok((playlist_rows(bytes, base)?, hints));
    }

    let digest = Sha256::digest(bytes).to_vec();
    let playlist_url = url(base)?.to_string();
    let mut base_msn: i64 = 0;
    let mut skipped_segments: i64 = 0;
    let mut seen_segments: i64 = 0;
    let mut disc_seq: i64 = 0;
    let mut part_idx: u32 = 0;
    let mut init_url = String::new();
    let mut init_range: Option<(u64, u64)> = None;
    let mut key_uri: Option<String> = None;
    let mut key_iv: Option<Vec<u8>> = None;
    let mut key_supported_for_segment = false;
    let mut anchored = false;
    let mut seg_pdt = RationalTime { ticks: 0, scale: 1, epoch: 0 };
    let mut part_pdt = RationalTime { ticks: 0, scale: 1, epoch: 0 };
    let mut prev_part_range: Option<(String, u64, u64)> = None;
    let mut parts: Vec<(bool, ScheduledPlaylist)> = Vec::new();
    let mut pending_seg_duration: Option<RationalTime> = None;

    for line in source.lines().map(str::trim).filter(|l| !l.is_empty() && *l != "#EXTM3U") {
        if let Some(value) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            base_msn = number(value.trim())?;
        } else if let Some(value) = line.strip_prefix("#EXT-X-DISCONTINUITY-SEQUENCE:") {
            disc_seq = number(value.trim())?;
        } else if line == "#EXT-X-DISCONTINUITY" {
            disc_seq = disc_seq.checked_add(1).ok_or(CoreError::Overflow)?;
            anchored = false;
            seg_pdt = RationalTime { ticks: 0, scale: 1, epoch: 0 };
            part_pdt = seg_pdt;
        } else if line.starts_with("#EXT-X-SKIP:") {
            let a = attributes(line)?;
            let n = number(a.get("SKIPPED-SEGMENTS").ok_or(CoreError::Unsupported)?.trim())?;
            if n > 0 && n <= 100_000 { skipped_segments = n; }
        } else if line.starts_with("#EXT-X-MAP:") {
            let a = attributes(line)?;
            if let Some(&uri) = a.get("URI") {
                init_url = resolve(base, uri)?;
                init_range = match a.get("BYTERANGE") {
                    Some(raw) => {
                        let (len, start) = raw.split_once('@').ok_or(CoreError::Unsupported)?;
                        Some(byte_range(len.trim(), start.trim())?)
                    }
                    None => None,
                };
            }
        } else if line.starts_with("#EXT-X-KEY:") {
            if is_supported_key_line(line) {
                let a = attributes(line)?;
                match a.get("METHOD").copied() {
                    Some("NONE") => { key_uri = None; key_iv = None; }
                    Some("AES-128") => {
                        key_uri = a.get("URI").map(|u| resolve(base, u)).transpose()?;
                        key_iv = a.get("IV").map(|iv| parse_hex_iv(iv)).transpose()?;
                    }
                    _ => {}
                }
                key_supported_for_segment = true;
            } else if !key_supported_for_segment {
                return Ok((playlist_rows(bytes, base)?, hints));
            }
        } else if let Some(tail) = line.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
            if let Ok(t) = pdt(tail) {
                anchored = true;
                seg_pdt = t;
                if part_idx == 0 { part_pdt = t; }
            }
        } else if let Some(tail) = line.strip_prefix("#EXTINF:") {
            pending_seg_duration = decimal(tail.split(',').next().unwrap_or("").trim()).ok();
        } else if line.starts_with("#EXT-X-PART:") {
            let Ok(a) = attributes(line) else { continue; };
            if a.get("GAP").is_some_and(|v| *v == "YES") {
                part_idx = part_idx.saturating_add(1);
                continue;
            }
            let (Some(&uri_raw), Some(&dur_raw)) = (a.get("URI"), a.get("DURATION")) else {
                part_idx = part_idx.saturating_add(1);
                continue;
            };
            let Ok(dur) = decimal(dur_raw) else { continue; };
            if dur.ticks <= 0 { continue; }
            let media_url = resolve(base, uri_raw)?;
            let range = match a.get("BYTERANGE") {
                Some(raw) => {
                    if let Some((len, start)) = raw.split_once('@') {
                        let r = byte_range(len.trim(), start.trim())?;
                        prev_part_range = Some((media_url.clone(), r.0, r.1));
                        Some(r)
                    } else if let (Ok(len), Some((prev_url, prev_s, prev_l))) = (number(raw.trim()), prev_part_range.as_ref()) {
                        if *prev_url == media_url {
                            let off = prev_s.checked_add(*prev_l).ok_or(CoreError::Extent)?;
                            let r = (off, len as u64);
                            prev_part_range = Some((media_url.clone(), r.0, r.1));
                            Some(r)
                        } else { None }
                    } else { None }
                }
                None => { prev_part_range = None; None }
            };
            let msn = base_msn.saturating_add(skipped_segments).saturating_add(seen_segments);
            let cur_part = part_idx;
            part_idx = part_idx.saturating_add(1);
            if cur_part as i64 >= crate::media_schedule::LL_PART_STRIDE { continue; }
            let seq = crate::media_schedule::LL_PART_BASE
                .saturating_add(msn.saturating_mul(crate::media_schedule::LL_PART_STRIDE))
                .saturating_add(i64::from(cur_part));
            let effective_iv = if key_uri.is_some() {
                Some(key_iv.clone().unwrap_or_else(|| crate::aes128::iv_from_sequence(msn).to_vec()))
            } else {
                None
            };
            let independent = a.get("INDEPENDENT").is_some_and(|v| *v == "YES");
            let origin = if anchored { ProgrammeTimeOrigin::HlsExtrapolated } else { ProgrammeTimeOrigin::HlsRelative };
            let row = ScheduledPlaylist {
                initialization_range: init_range,
                source_programme_time: Some(part_pdt),
                programme_time_origin: origin,
                row: MediaPlaylist {
                    url: playlist_url.clone(),
                    digest: digest.clone(),
                    media_url,
                    initialization_url: init_url.clone(),
                    sequence: seq,
                    discontinuity: disc_seq,
                    programme_date_time: part_pdt,
                    duration: dur,
                    range_start: range.map(|r| r.0),
                    range_length: range.map(|r| r.1),
                    end_list: false,
                    key_uri: key_uri.clone(),
                    key_iv: effective_iv,
                },
            };
            part_pdt = map_programme(part_pdt, dur)?;
            parts.push((independent, row));
        } else if !line.starts_with('#') {
            seen_segments = seen_segments.saturating_add(1);
            if let Some(d) = pending_seg_duration.take() {
                seg_pdt = map_programme(seg_pdt, d)?;
                if part_idx == 0 { part_pdt = seg_pdt; }
            }
            part_idx = 0;
            key_supported_for_segment = false;
        }
    }

    // Require at least 2 published parts and at least one INDEPENDENT=YES keyframe part.
    if parts.len() < 2 || !parts.iter().any(|(indep, _)| *indep) {
        return Ok((playlist_rows(bytes, base)?, hints));
    }
    if parts.len() > LIVE_SEGMENT_LIMIT {
        parts.drain(..parts.len() - LIVE_SEGMENT_LIMIT);
    }

    // Pick the latest INDEPENDENT=YES part whose span to live edge >= part_hold_back (or 2 * part_target).
    let hold_goal = hints.part_hold_back
        .unwrap_or_else(|| hints.part_target.unwrap_or(500_000_000).saturating_mul(2));
    let mut span_ns = 0u64;
    let mut best_indep: Option<usize> = None;
    for (idx, (indep, row)) in parts.iter().enumerate().rev() {
        span_ns = span_ns.saturating_add(crate::media_schedule::nanos(row.duration).unwrap_or(0));
        if *indep {
            best_indep = Some(idx);
            if span_ns >= hold_goal { break; }
        }
    }
    hints.independent_start_idx = best_indep;
    let rows = parts.into_iter().map(|(_, r)| r).collect();
    Ok((rows, hints))
}

#[test]
fn long_vod_preserves_the_timeline_without_expanding_live_windows() {
    let mut manifest = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:4\n");
    for i in 0..181 {
        manifest.push_str(&format!("#EXTINF:4,\nseg-{i}.ts\n"));
    }
    let base = "https://example.test/vod/index.m3u8";
    let live_rows = playlist_rows(manifest.as_bytes(), base).unwrap();
    assert_eq!(live_rows.len(), LIVE_SEGMENT_LIMIT);
    assert_eq!(live_rows[0].sequence, (181 - LIVE_SEGMENT_LIMIT) as i64);
    assert_eq!(live_rows.last().unwrap().sequence, 180);
    assert_eq!(live_rows.last().unwrap().programme_date_time.ticks, 720);
    manifest.push_str("#EXT-X-ENDLIST\n");
    let rows = playlist_rows(manifest.as_bytes(), base).unwrap();
    assert_eq!(rows.len(), 181);
    assert_eq!(rows[180].sequence, 180);
    assert_eq!(rows[180].programme_date_time.ticks, 720);
}

#[test]
fn initialization_ranges_are_distinct_from_media_ranges_and_from_each_other() {
    let manifest = b"#EXTM3U\n#EXT-X-MAP:URI=\"main.mp4\",BYTERANGE=\"720@0\"\n#EXTINF:4,\n#EXT-X-BYTERANGE:1000@720\nmain.mp4\n#EXT-X-MAP:URI=\"main.mp4\",BYTERANGE=\"730@1720\"\n#EXTINF:4,\n#EXT-X-BYTERANGE:1100@2450\nmain.mp4\n#EXT-X-ENDLIST\n";
    let rows = playlist_rows(manifest, "https://example.test/watch/track.m3u8").unwrap();
    let media = "https://example.test/watch/main.mp4";
    assert!(rows[0].matches_initialization(media, Some(0), Some(720)));
    assert_eq!(rows[0].range_start.zip(rows[0].range_length), Some((720, 1000)));
    assert!(rows[1].matches_initialization(media, Some(1720), Some(730)));
    assert!(!rows[1].matches_initialization(media, Some(0), Some(720)));
    assert!(!rows[0].same_initialization(&rows[1]));
}

#[test]
fn subtitle_renditions_follow_only_selected_video_group() {
    let input = br#"#EXTM3U
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="a",NAME="Chinese",LANGUAGE="zh",URI="cc/a.m3u8"
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="a",NAME="Cross",URI="https://other.test/cc"
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="b",NAME="English",LANGUAGE="en",FORCED=YES,URI="b.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=5,SUBTITLES="a"
v1.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=4,SUBTITLES="b"
v2.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3
v3.m3u8
"#;
    let variants = master_variants(input, "https://example.test/live/master.m3u8").unwrap();
    let read = |i:usize| serde_json::from_str::<serde_json::Value>(variants[i].subtitle_group.as_ref().unwrap()).unwrap();
    assert_eq!(read(0).as_array().unwrap().len(),1);
    assert_eq!(read(0)[0]["url"],"https://example.test/live/cc/a.m3u8");
    assert_eq!(read(1)[0]["forced"],true);
    assert!(variants[2].subtitle_group.is_none());
}

#[test]
fn ll_hls_hints_and_blocking_reload_url_preserve_existing_query() {
    let manifest = br#"#EXTM3U
#EXT-X-TARGETDURATION:4
#EXT-X-MEDIA-SEQUENCE:100
#EXT-X-PART-INF:PART-TARGET=0.500
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.500
#EXTINF:4.0,
seg100.m4s
#EXTINF:4.0,
seg101.m4s
#EXT-X-PART:DURATION=0.500,URI="seg102.0.m4s",INDEPENDENT=YES
#EXT-X-PART:DURATION=0.500,URI="seg102.1.m4s"
"#;
    let hints = hls_hints(manifest).unwrap();
    assert!(hints.can_block_reload);
    assert_eq!(hints.part_target, Some(500_000_000));
    assert_eq!(hints.part_hold_back, Some(1_500_000_000));
    assert_eq!(hints.next_msn, Some(102));
    assert_eq!(hints.next_part, Some(2));
    let url = blocking_reload_url("https://cdn.test/live/v.m3u8?token=abc&_HLS_msn=99", &hints);
    assert_eq!(url, "https://cdn.test/live/v.m3u8?token=abc&_HLS_msn=102&_HLS_part=2");
}

#[test]
fn audio_renditions_populate_audio_group_per_variant() {
    let input = br#"#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="aud",NAME="English",LANGUAGE="en",DEFAULT=YES,URI="a_en.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="aud",NAME="Chinese",LANGUAGE="zh",URI="a_zh.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="aud",NAME="Cross",URI="https://other.test/a.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=5000000,AUDIO="aud"
v1.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000000
v2.m3u8
"#;
    let variants = master_variants(input, "https://example.test/live/master.m3u8").unwrap();
    let group: serde_json::Value = serde_json::from_str(variants[0].audio_group.as_ref().unwrap()).unwrap();
    let arr = group.as_array().unwrap();
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["name"], "English");
    assert_eq!(arr[0]["default"], true);
    assert_eq!(arr[0]["url"], "https://example.test/live/a_en.m3u8");
    assert_eq!(arr[1]["name"], "Chinese");
    assert_eq!(arr[1]["language"], "zh");
    assert_eq!(arr[1]["url"], "https://example.test/live/a_zh.m3u8");
    assert!(variants[1].audio_group.is_none());
}

#[test]
fn long_live_window_preserves_state_and_handles_llhls_trailing_pdt_and_multi_key() {
    let mut manifest = String::from(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE: 100\n\
         #EXT-X-MAP:URI=\"init.mp4\"\n\
         #EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\",IV=0x00000000000000000000000000000001\n\
         #EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://drm\",KEYFORMAT=\"com.apple.streamingkeydelivery\"\n\
         #EXT-X-PROGRAM-DATE-TIME:2026-12-28T10:00:00Z\n",
    );
    for i in 0..200 {
        if i == 10 {
            manifest.push_str("#EXT-X-DISCONTINUITY\n");
            manifest.push_str("#EXT-X-PROGRAM-DATE-TIME:2026-12-28T10:05:00Z\n");
        }
        manifest.push_str(&format!("#EXTINF:4.0,\nseg-{i}.m4s\n"));
    }
    manifest.push_str("#EXT-X-PROGRAM-DATE-TIME:2026-12-28T10:17:40Z\n");
    manifest.push_str("#EXT-X-PART:DURATION=1.0,URI=\"seg-200.0.m4s\"\n");
    manifest.push_str("#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"seg-200.1.m4s\"\n");
    let rows = playlist_rows(manifest.as_bytes(), "https://example.test/live/stream.m3u8").unwrap();
    assert_eq!(rows.len(), LIVE_SEGMENT_LIMIT);
    assert_eq!(rows[0].sequence, 100 + (200 - LIVE_SEGMENT_LIMIT) as i64);
    assert_eq!(rows[0].discontinuity, 1);
    assert_eq!(rows[0].initialization_url, "https://example.test/live/init.mp4");
    assert_eq!(rows[0].key_uri.as_deref(), Some("https://example.test/live/key.bin"));
    assert_eq!(rows.last().unwrap().sequence, 299);
}

#[test]
fn master_attributes_tolerate_spaces_and_uppercase_codecs() {
    let input = br#"#EXTM3U
#EXT-X-STREAM-INF: BANDWIDTH=5000000, CODECS="AVC1.640028, MP4A.40.2", RESOLUTION=1920x1080
high.m3u8
"#;
    let variants = master_variants(input, "https://example.test/live/master.m3u8").unwrap();
    assert_eq!(variants.len(), 1);
    assert_eq!(variants[0].family, 1);
    assert_eq!(variants[0].audio_family, 1);
    assert!(variants[0].aac_lc);
    assert_eq!(variants[0].width, 1920);
}
