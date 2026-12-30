use serde::Deserialize;

/// One point on the player's unwrapped media timeline paired with its 33-bit
/// transport timestamp. Resolve a WebVTT cue in the nearest half-wrap.
#[derive(Clone, Copy, Debug, Deserialize)]
pub(super) struct WebVtt {
    pub(super) anchor_us: i64,
    pub(super) anchor_ticks: u64,
    #[serde(default)]
    pub(super) map: Option<Map>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub(super) struct Map {
    pub(super) local_us: i64,
    pub(super) mpegts: u64,
}

impl WebVtt {
    pub fn interval(self, start: i64, end: i64) -> Option<(i64, i64)> {
        const WRAP: i128 = 1 << 33;
        let map = self.map.unwrap_or_default();
        if map.mpegts >= WRAP as u64 || self.anchor_ticks >= WRAP as u64 || end <= start {
            return None;
        }
        // Work in 1/9 microsecond units. Only round once, after unwrapping.
        let delta = (i128::from(map.mpegts) - i128::from(self.anchor_ticks)) * 100
            + (i128::from(start) - i128::from(map.local_us)) * 9;
        let half = WRAP * 50;
        let near = (delta + half).rem_euclid(2 * half) - half;
        if near == -half {
            return None;
        }
        let pts = self.anchor_us.checked_add((near / 9) as i64)?;
        Some((pts, pts.checked_add(end.checked_sub(start)?)?))
    }
}
