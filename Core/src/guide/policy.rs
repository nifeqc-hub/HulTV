use crate::catalog::Source;
use std::collections::{HashMap, HashSet};

pub const WINDOWS: i64 = 12;
pub const HORIZON: i64 = WINDOWS * SPAN;
pub const SPAN: i64 = 6 * 3600;

pub fn available(reference: i64, last: Option<i64>) -> i64 {
    last.map_or(WINDOWS, |t| {
        (t.saturating_sub(reference) / SPAN + 1).max(WINDOWS)
    })
}

pub fn bounds(reference: i64, index: i64) -> Result<(i64, i64), &'static str> {
    requested_bounds(reference, index, WINDOWS)
}

pub fn requested_bounds(
    reference: i64,
    index: i64,
    count: i64,
) -> Result<(i64, i64), &'static str> {
    if !(0..count).contains(&index) {
        return Err("invalidWindow");
    }
    let from = reference
        .checked_add(index.checked_mul(SPAN).ok_or("invalidWindow")?)
        .ok_or("invalidWindow")?;
    Ok((from, from.checked_add(SPAN).ok_or("invalidWindow")?))
}

#[unsafe(no_mangle)]
pub extern "C" fn iptv_can_refresh(active: bool, busy: bool, browsing: bool) -> bool {
    active && !busy && !browsing
}

pub const RESUME_SECONDS: u64 = 15;

// Pure clock policy, called before a database is available. See iptv.h for trigger IDs.
#[unsafe(no_mangle)]
pub extern "C" fn iptv_guide_deadline(trigger: u32, now_ms: i64) -> i64 {
    let wait = match trigger {
        0 => 60_000,
        1 => RESUME_SECONDS as i64 * 1000,
        2 => 30_000,
        3 => 3_600_000 - now_ms.rem_euclid(3_600_000),
        _ => return i64::MAX,
    };
    now_ms.saturating_add(wait)
}

// Return positions only. In particular, never serialize Xtream credentials into a reply.
pub fn candidates(sources: &[Source], hints: &HashMap<String, Vec<String>>) -> Vec<(u32, usize)> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for source in sources {
        if !source.enabled || (source.kind.is_some() && source.last_success.is_none()) {
            continue;
        }
        let Some(urls) = hints.get(&source.slot.to_string()) else {
            continue;
        };
        let limit = if source.kind.as_deref() == Some("xtream") {
            1
        } else {
            16
        };
        for (index, address) in urls.iter().take(limit).enumerate() {
            let Some(url) = super::catalog::guide_url(address, None) else {
                continue;
            };
            if seen.insert(url) {
                result.push((source.slot, index));
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_deadlines_and_window_edges() {
        assert!(iptv_can_refresh(true, false, false));
        assert!(!iptv_can_refresh(false, false, false));
        assert!(!iptv_can_refresh(true, true, false));
        assert!(!iptv_can_refresh(true, false, true));
        assert_eq!(iptv_guide_deadline(0, 250), 60_250);
        assert_eq!(iptv_guide_deadline(1, 250), 15_250);
        assert_eq!(iptv_guide_deadline(2, 250), 30_250);
        assert_eq!(iptv_guide_deadline(3, 3_599_999), 3_600_000);
        assert_eq!(iptv_guide_deadline(3, 3_600_000), 7_200_000);
        assert_eq!(bounds(1, 0), Ok((1, 21601)));
        assert_eq!(bounds(1, 11), Ok((237601, 259201)));
        assert!(bounds(1, -1).is_err());
        assert!(bounds(1, 12).is_err());
        assert!(bounds(i64::MAX, 0).is_err());
    }

    #[test]
    fn eligible_hints_keep_first_slot_and_original_positions() {
        let source = |slot, kind: Option<&str>, last_success| Source {
            slot,
            kind: kind.map(str::to_owned),
            last_success,
            name: String::new(),
            namespace: String::new(),
            channel_count: 0,
            enabled: true,
            instance: String::new(),
        };
        let sources = [
            source(1, None, None),
            source(2, Some("m3u"), None),
            source(3, Some("xtream"), Some(1)),
            source(4, Some("m3u"), Some(2)),
        ];
        let hints = HashMap::from([
            (
                "1".to_string(),
                vec![
                    "file:///local".into(),
                    "https://EXAMPLE.org:443/x#one".into(),
                ],
            ),
            (
                "2".to_string(),
                vec!["https://example.org/unavailable".into()],
            ),
            (
                "3".to_string(),
                vec![
                    "https://example.org/xmltv.php?password=secret".into(),
                    "https://other.org/extra".into(),
                ],
            ),
            (
                "4".to_string(),
                vec![
                    "https://example.org/x".into(),
                    "https://user:pw@example.org/".into(),
                    "https://example.org/x?q=1".into(),
                ],
            ),
            ("5".to_string(), vec!["https://unknown.org/".into()]),
        ]);
        assert_eq!(candidates(&sources, &hints), vec![(1, 1), (3, 0), (4, 2)]);
    }
}
