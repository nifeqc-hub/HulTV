use super::Entry;
use url::Url;

fn metadata(line: &str) -> Option<(&str, &str)> {
    let mut quoted = false;
    let mut first_comma = None;
    for (index, ch) in line.char_indices() {
        match ch {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                first_comma = Some(index);
                break;
            }
            _ => {}
        }
    }
    let idx = first_comma?;
    let attrs = &line[..idx];
    let rest = line[idx + 1..].trim();
    // Handle quirky M3U lines like `#EXTINF:-1,tvg-id="CCTV1" group-title="National",CCTV1`
    // where an extra comma appears right after the duration before the attributes.
    if !attrs.contains('=') && rest.contains('=') {
        if let Some((nested_attrs, nested_name)) = metadata(rest) {
            if nested_attrs.contains('=') {
                return Some((nested_attrs, nested_name));
            }
        }
    }
    Some((attrs, rest))
}

fn attribute(mut attributes: &str, key: &str) -> String {
    while !attributes.is_empty() {
        attributes = attributes.trim_start();
        let Some(end) = attributes.find(|ch: char| ch.is_whitespace() || ch == '=') else {
            break;
        };
        let name = &attributes[..end];
        attributes = attributes[end..].trim_start();
        let Some(rest) = attributes.strip_prefix('=') else {
            continue;
        };
        attributes = rest.trim_start();
        let (value, remainder) = if let Some(quoted) = attributes.strip_prefix('"') {
            let Some((value, remainder)) = quoted.split_once('"') else {
                break;
            };
            (value, remainder)
        } else {
            let end = attributes
                .find(char::is_whitespace)
                .unwrap_or(attributes.len());
            attributes.split_at(end)
        };
        if name.eq_ignore_ascii_case(key) {
            return value.trim().to_owned();
        }
        attributes = remainder;
    }
    String::new()
}

const LIVE_URL_SCHEMES: [&str; 9] = [
    "http://", "https://", "udp://", "rtp://", "rtsp://", "rtsps://", "rtmp://", "rtmps://",
    "igmp://",
];

fn normalize_stream_url(raw: &str, base: Option<&Url>) -> Option<String> {
    let mut candidate = raw.trim();
    if let Some((before_pipe, _)) = candidate.split_once('|') {
        candidate = before_pipe.trim();
    }
    if let Some((before_dollar, _)) = candidate.split_once('$') {
        if before_dollar.contains("://") {
            candidate = before_dollar.trim();
        }
    }
    if candidate.is_empty() {
        return None;
    }
    let normalized_owned;
    if let Some(sep) = candidate.find("://") {
        let scheme = &candidate[..sep];
        let rest = &candidate[sep + 3..];
        if scheme.eq_ignore_ascii_case("igmp") {
            let trimmed_rest = rest.strip_prefix('@').unwrap_or(rest);
            normalized_owned = format!("udp://{trimmed_rest}");
            candidate = &normalized_owned;
        } else if (scheme.eq_ignore_ascii_case("udp") || scheme.eq_ignore_ascii_case("rtp"))
            && rest.starts_with('@')
        {
            normalized_owned = format!("{}://{}", scheme.to_ascii_lowercase(), &rest[1..]);
            candidate = &normalized_owned;
        }
    }
    let mut parsed = match base {
        Some(base) => base.join(candidate),
        None => Url::parse(candidate),
    }
    .ok()?;
    if !matches!(
        parsed.scheme(),
        "http" | "https" | "udp" | "rtp" | "rtsp" | "rtsps" | "rtmp" | "rtmps"
    ) || parsed.host().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    parsed.set_fragment(None);
    Some(parsed.into())
}

fn find_next_route_separator(cursor: &str) -> Option<usize> {
    let lower = cursor.to_ascii_lowercase();
    LIVE_URL_SCHEMES
        .iter()
        .filter_map(|scheme| lower.find(&format!("#{scheme}")))
        .min()
}

fn looks_like_txt_genre(clean: &str) -> bool {
    let lower = clean.to_ascii_lowercase();
    lower.contains(",#genre#")
        || LIVE_URL_SCHEMES
            .iter()
            .any(|scheme| lower.contains(&format!(",{scheme}")))
}

fn parse_txt_genre(text: &str, base: Option<&Url>) -> Result<Vec<Entry>, &'static str> {
    let mut entries = Vec::new();
    let mut current_group = String::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let Some((left, right)) = line.split_once(',') else {
            continue;
        };
        let name = left.trim();
        let value = right.trim();
        if value.eq_ignore_ascii_case("#genre#") {
            current_group = name.to_owned();
            continue;
        }
        if name.is_empty() || value.is_empty() {
            continue;
        }
        // Support multi-route lines separated by `#<scheme>://`
        let mut cursor = value;
        while !cursor.is_empty() {
            let split_at = find_next_route_separator(cursor);
            let (part, next) = match split_at {
                Some(idx) => (&cursor[..idx], &cursor[idx + 1..]),
                None => (cursor, ""),
            };
            if let Some(address) = normalize_stream_url(part, base) {
                entries.push(Entry {
                    adult: false,
                    name: name.to_owned(),
                    id: String::new(),
                    group: current_group.clone(),
                    address,
                });
            }
            cursor = next;
        }
    }
    if entries.is_empty() {
        return Err("emptyPlaylist");
    }
    Ok(entries)
}

fn parse_json_channels(text: &str, base: Option<&Url>) -> Result<Vec<Entry>, &'static str> {
    let root: serde_json::Value = serde_json::from_str(text).map_err(|_| "invalidPlaylist")?;
    let mut entries = Vec::new();

    fn push_item(
        item: &serde_json::Value,
        inherited_group: &str,
        base: Option<&Url>,
        entries: &mut Vec<Entry>,
    ) {
        let Some(obj) = item.as_object() else {
            return;
        };
        let name = obj
            .get("name")
            .or_else(|| obj.get("title"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or_default();
        let group = obj
            .get("group")
            .or_else(|| obj.get("group_title"))
            .or_else(|| obj.get("group-title"))
            .or_else(|| obj.get("category"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(inherited_group);
        let id = obj
            .get("tvg_id")
            .or_else(|| obj.get("tvg-id"))
            .or_else(|| obj.get("id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or_default();
        let adult = obj
            .get("adult")
            .and_then(|v| v.as_bool().or_else(|| v.as_i64().map(|n| n != 0)))
            .unwrap_or(false);

        if let Some(sub_channels) = obj.get("channels").and_then(|v| v.as_array()) {
            let sub_group = if !name.is_empty() { name } else { group };
            for child in sub_channels {
                push_item(child, sub_group, base, entries);
            }
            return;
        }
        if name.is_empty() {
            return;
        }
        if let Some(single) = obj
            .get("url")
            .or_else(|| obj.get("address"))
            .or_else(|| obj.get("stream"))
            .and_then(|v| v.as_str())
        {
            if let Some(address) = normalize_stream_url(single, base) {
                entries.push(Entry {
                    adult,
                    name: name.to_owned(),
                    id: id.to_owned(),
                    group: group.to_owned(),
                    address,
                });
            }
        }
        if let Some(urls) = obj.get("urls").and_then(|v| v.as_array()) {
            for u in urls.iter().filter_map(|v| v.as_str()) {
                if let Some(address) = normalize_stream_url(u, base) {
                    entries.push(Entry {
                        adult,
                        name: name.to_owned(),
                        id: id.to_owned(),
                        group: group.to_owned(),
                        address,
                    });
                }
            }
        }
    }

    match &root {
        serde_json::Value::Array(items) => {
            for item in items {
                push_item(item, "", base, &mut entries);
            }
        }
        serde_json::Value::Object(map) => {
            if let Some(items) = map
                .get("channels")
                .or_else(|| map.get("lives"))
                .or_else(|| map.get("list"))
                .and_then(|v| v.as_array())
            {
                for item in items {
                    push_item(item, "", base, &mut entries);
                }
            }
        }
        _ => return Err("invalidPlaylist"),
    }

    if entries.is_empty() {
        return Err("emptyPlaylist");
    }
    Ok(entries)
}

pub fn parse(text: &str, base: Option<&str>) -> Result<Vec<Entry>, &'static str> {
    if text.len() > 24 * 1024 * 1024 {
        return Err("playlistTooLarge");
    }
    let clean = text.trim_start_matches('\u{feff}').trim();
    if clean.is_empty() {
        return Err("invalidPlaylist");
    }
    let base = base.and_then(|value| Url::parse(value).ok());

    // 1. JSON live channel lists (TVBox / IPTV JSON)
    if clean.starts_with('[') || clean.starts_with('{') {
        return parse_json_channels(clean, base.as_ref());
    }

    let has_extm3u = clean
        .lines()
        .take(5)
        .any(|l| l.trim().split_whitespace().next() == Some("#EXTM3U"));
    let has_extinf = clean.lines().any(|l| l.trim().starts_with("#EXTINF:"));

    // 2. DIYP / TVBox TXT `#genre#` format (or `ChannelName,<scheme>://...` lines)
    if !has_extm3u && !has_extinf {
        if looks_like_txt_genre(clean) {
            return parse_txt_genre(clean, base.as_ref());
        }
        return Err("invalidPlaylist");
    }

    // 3. Standard & tolerant M3U / M3U8
    let mut entries = Vec::new();
    let mut pending: Option<(String, String, String, bool)> = None;
    for raw_line in clean.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("#EXTM3U") {
            continue;
        }
        if let Some(payload) = line.strip_prefix("#EXTINF:") {
            if let Some((attrs, name)) = metadata(payload) {
                let id = attribute(attrs, "tvg-id");
                let name = if name.is_empty() {
                    attribute(attrs, "tvg-name")
                } else {
                    name.to_owned()
                };
                let adult = matches!(
                    attribute(attrs, "adult").to_ascii_lowercase().as_str(),
                    "1" | "true"
                );
                pending = Some((name, id, attribute(attrs, "group-title"), adult));
            }
        } else if let Some(grp) = line.strip_prefix("#EXTGRP:") {
            let grp = grp.trim();
            if !grp.is_empty() {
                if let Some((_, _, ref mut group, _)) = pending {
                    if group.is_empty() {
                        *group = grp.to_owned();
                    }
                }
            }
        } else if line.starts_with('#') {
            // Gracefully ignore #EXTVLCOPT:, #KODIPROP:, #EXT-X-*, and comments.
            continue;
        } else if let Some(address) = normalize_stream_url(line, base.as_ref()) {
            if let Some((name, id, group, adult)) = pending.take() {
                if !name.is_empty() {
                    entries.push(Entry {
                        adult,
                        name,
                        id,
                        group,
                        address,
                    });
                }
            }
        }
        // Bare non-URL text lines (e.g. section dividers) are ignored without aborting the playlist.
    }
    if entries.is_empty() {
        if pending.is_some() {
            return Err("incompletePlaylist");
        }
        return Err("emptyPlaylist");
    }
    Ok(entries)
}

pub(crate) fn guide_url(value: &str, base: Option<&Url>) -> Option<String> {
    if value.len() > 4096 {
        return None;
    }
    let mut url = Url::options().base_url(base).parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    url.set_fragment(None);
    Some(url.to_string())
}

pub(crate) fn guide_links(text: &str, base: Option<&str>) -> Vec<String> {
    let Some(header) = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .and_then(|s| s.strip_prefix("#EXTM3U"))
    else {
        return Vec::new();
    };
    let base = base.and_then(|s| Url::parse(s).ok());
    let mut links = Vec::new();
    for key in ["x-tvg-url", "url-tvg", "tvg-url", "epg-url"] {
        for value in attribute(header, key)
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 4096)
        {
            let Some(link) = guide_url(value, base.as_ref()) else {
                continue;
            };
            if !links.contains(&link) {
                links.push(link);
            }
            if links.len() == 16 {
                return links;
            }
        }
    }
    links
}

#[cfg(test)]
mod format_tests {
    use super::parse;

    #[test]
    fn parses_quirky_m3u_txt_genre_and_json_subscriptions() {
        let quirky_m3u = "\u{feff}#EXTM3U tvg-url=\"https://epg.pw/xmltv/epg_CN.xml.gz\"\n\
SECTION_START///\n\
SECTION_END///\n\
#EXTINF:-1,tvg-id=\"CCTV1\" tvg-name=\"CCTV1\" group-title=\"National-UHD\",CCTV1\n\
#EXTVLCOPT:http-user-agent=AptvPlayer/1.4\n\
https://v0.ekuai.asia/live9/iptv.php?h=abc&t=3OZ0N28X|User-Agent=Test\n\
#EXTINF:-1,BadRoute\n\
ftp://ignored.invalid/live/1\n\
#EXTINF:-1,CredsRejected\n\
https://user:pass@example.invalid/secret.m3u8\n\
#EXTINF:-1,CCTV2\n\
#EXTGRP:National\n\
https://example.invalid/cctv2.m3u8$UHD\n\
#EXTINF:-1,MulticastUDP\n\
udp://@239.1.1.1:1234\n\
#EXTINF:-1,MulticastIGMP\n\
igmp://@239.1.1.2:1234\n\
#EXTINF:-1,MulticastRTP\n\
rtp://@239.1.1.3:1234\n\
#EXTINF:-1,LiveRTSPS\n\
rtsps://live.example.invalid:322/stream1\n\
#EXTINF:-1,LiveRTMP\n\
rtmp://live.example.invalid/live/ch1\n\
#EXTINF:-1,LiveRTMPS\n\
rtmps://live.example.invalid/live/ch2#frag\n";
        let m3u_entries = parse(quirky_m3u, None).unwrap();
        assert_eq!(m3u_entries.len(), 8);
        assert_eq!(m3u_entries[0].name, "CCTV1");
        assert_eq!(m3u_entries[0].id, "CCTV1");
        assert_eq!(m3u_entries[0].group, "National-UHD");
        assert_eq!(
            m3u_entries[0].address,
            "https://v0.ekuai.asia/live9/iptv.php?h=abc&t=3OZ0N28X"
        );
        assert_eq!(m3u_entries[1].name, "CCTV2");
        assert_eq!(m3u_entries[1].group, "National");
        assert_eq!(m3u_entries[1].address, "https://example.invalid/cctv2.m3u8");
        assert_eq!(m3u_entries[2].address, "udp://239.1.1.1:1234");
        assert_eq!(m3u_entries[3].address, "udp://239.1.1.2:1234");
        assert_eq!(m3u_entries[4].address, "rtp://239.1.1.3:1234");
        assert_eq!(
            m3u_entries[5].address,
            "rtsps://live.example.invalid:322/stream1"
        );
        assert_eq!(
            m3u_entries[6].address,
            "rtmp://live.example.invalid/live/ch1"
        );
        assert_eq!(
            m3u_entries[7].address,
            "rtmps://live.example.invalid/live/ch2"
        );

        let txt = "National,#genre#\n\
CCTV1,https://example.invalid/a.m3u8#https://example.invalid/b.m3u8$HD#rtp://@239.1.1.9:5000#rtmp://live.example.invalid/app/s1\n\
Satellite,#genre#\n\
HunanTV,http://example.invalid/hunan.m3u8\n";
        let txt_entries = parse(txt, None).unwrap();
        assert_eq!(txt_entries.len(), 5);
        assert_eq!(txt_entries[0].group, "National");
        assert_eq!(txt_entries[1].address, "https://example.invalid/b.m3u8");
        assert_eq!(txt_entries[2].address, "rtp://239.1.1.9:5000");
        assert_eq!(txt_entries[3].address, "rtmp://live.example.invalid/app/s1");
        assert_eq!(txt_entries[4].group, "Satellite");

        let direct_txt = "CCTV5,rtp://@239.2.2.2:1234#rtsp://10.0.0.1:554/live\n";
        let direct_txt_entries = parse(direct_txt, None).unwrap();
        assert_eq!(direct_txt_entries.len(), 2);
        assert_eq!(direct_txt_entries[0].address, "rtp://239.2.2.2:1234");
        assert_eq!(direct_txt_entries[1].address, "rtsp://10.0.0.1:554/live");

        let json = r#"[{"name":"National","channels":[{"name":"CCTV1","tvg-id":"cctv1","urls":["https://example.invalid/1.m3u8","https://example.invalid/2.m3u8"]}]}]"#;
        let json_entries = parse(json, None).unwrap();
        assert_eq!(json_entries.len(), 2);
        assert_eq!(json_entries[0].group, "National");
        assert_eq!(json_entries[0].id, "cctv1");
        assert_eq!(json_entries[1].address, "https://example.invalid/2.m3u8");
    }
}
