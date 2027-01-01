//! Session-local HLS adaptation. Estimates use completed transport time, not parser time.
use super::*;
use crate::source::MasterVariant;

const SECOND: u64 = 1_000_000_000;
const COLD_START_RATE: u64 = 2_000_000;
const WARM_START_RATE: u64 = 2_800_000;

#[derive(Default)]
pub(super) struct Controller {
    samples: u8,
    fast: Option<u64>,
    slow: Option<u64>,
    good: u8,
    weak: u8,
    earliest_up: u64,
    retry_after: u64,
    pub(super) pending: Option<usize>,
    pub(super) more: bool,
    pub(super) more_listed: bool,
    pub(super) tail: std::collections::VecDeque<ScheduledPlaylist>,
    hints: schedule::HlsHints,
}

fn compatible(a: &MasterVariant, b: &MasterVariant) -> bool {
    startup_compatible(a, b)
}

pub(super) fn recovery_rate(variants: &[MasterVariant], index: usize) -> Option<u64> {
    let current = variants.get(index)?;
    let top = variants.first()?;
    variants.iter().filter(|variant| compatible(current, variant)
        && (variant.selected.video == top.selected.video || compatible(top, variant))
        && variant.bandwidth < current.bandwidth
        && (current.height == 0 || variant.height <= current.height))
        .map(|variant| variant.bandwidth).min()
}

fn startup_compatible(a: &MasterVariant, b: &MasterVariant) -> bool {
    let same_layout = (a.selected.video == a.selected.audio && b.selected.video == b.selected.audio)
        || (a.selected.video != a.selected.audio && b.selected.video != b.selected.audio
            && a.selected.audio == b.selected.audio);
    same_layout
        && a.selected.video != b.selected.video && a.bandwidth > 0 && b.bandwidth > 0
        && a.family == b.family && a.audio_family == b.audio_family && a.range == b.range
}

pub(crate) fn initial(variants: &[MasterVariant], hint: Option<u64>) -> usize {
    let top = &variants[0];
    if let Some(limit) = hint.filter(|&v| v > 0 && top.bandwidth > 0) {
        let limit = limit.min(WARM_START_RATE);
        let tiers = variants.iter().enumerate().filter(|(i, v)| *i == 0 || startup_compatible(top, v));
        // A strong previous session shortens the path back to HD through the
        // normal buffered upshift. It must not restore a large first segment.
        let within_budget = |v: &MasterVariant| v.bandwidth <= limit;
        return tiers.clone().filter(|(_, v)| within_budget(v) && (480..=720).contains(&v.height))
            .max_by_key(|(_, v)| (v.height, v.bandwidth))
            .or_else(|| tiers.clone().filter(|(_, v)| within_budget(v) && v.height <= 720)
                .max_by_key(|(_, v)| (v.height, v.bandwidth)))
            .or_else(|| tiers.min_by_key(|(_, v)| v.bandwidth)).map_or(0, |(i, _)| i);
    }
    if top.bandwidth <= COLD_START_RATE && top.height <= 720 { return 0; }
    let candidates = variants.iter().enumerate().skip(1)
        .filter(|(_, v)| startup_compatible(top, v) && v.bandwidth < top.bandwidth);
    candidates.clone().find(|(_, v)| v.bandwidth <= COLD_START_RATE && (480..=720).contains(&v.height))
        .or_else(|| candidates.clone().find(|(_, v)| v.bandwidth <= COLD_START_RATE))
        .or_else(|| candidates.min_by_key(|(_, v)| v.bandwidth))
        .map_or(0, |(i, _)| i)
}

fn smooth(old: Option<u64>, sample: u64, weight: u64) -> u64 {
    old.map_or(sample, |value| (value * (8 - weight) + sample * weight) / 8)
}

impl Controller {
    pub(super) fn learned(&self) -> Option<u64> {
        if self.samples < 3 || self.weak != 0 { return None; }
        Some(self.fast?.min(self.slow?))
    }

    fn observe(&mut self, variants: &[MasterVariant], index: usize, now: u64,
               bytes: u64, elapsed: u64, duration: u64, lead: Option<u64>) {
        if self.pending.is_some() || variants.len() < 2 || duration == 0 { return; }
        let Some(current) = variants.get(index) else { return; };
        if current.bandwidth == 0 { return; }
        let cost = u128::from(elapsed) * 100 / u128::from(duration);
        // Cache hits and tiny fragments are poor indicators of sustained network capacity.
        if elapsed < 20_000_000 || bytes < 16 * 1024 {
            self.good = 0;
            if cost < 95 { return; }
        } else {
            let rate = (u128::from(bytes) * 8_000_000_000 / u128::from(elapsed))
                .min(2_000_000_000) as u64;
            self.samples = self.samples.saturating_add(1);
            self.fast = Some(smooth(self.fast, rate, 5));
            self.slow = Some(smooth(self.slow, rate, 2));
        }
        let capacity = self.fast.zip(self.slow).map_or(0, |(a,b)| a.min(b));
        let low = lead.is_some_and(|v| v < (duration / 2).clamp(500_000_000, 2 * SECOND));
        let healthy_lead = lead.is_some_and(|v| v >= 3 * SECOND);
        let ample_capacity = capacity >= current.bandwidth.saturating_mul(2);
        let urgent = (cost >= 95 && !healthy_lead)
            || (cost >= 150 && !(healthy_lead && ample_capacity))
            || (low && cost >= 70);
        let weak = (cost >= 80 && !(healthy_lead && ample_capacity))
            || (cost >= 55 && capacity < current.bandwidth);
        self.weak = if weak { self.weak.saturating_add(1) } else { 0 };
        if now < self.retry_after { return; }

        let choices = variants.iter().enumerate().filter(|(_, v)| compatible(current, v));
        let weak_limit = if healthy_lead { 3 } else { 2 };
        if urgent || self.weak >= weak_limit {
            self.good = 0;
            let budget = capacity * (if urgent { 70 } else { 85 }) / 100;
            let lower = choices.filter(|(_, v)| v.bandwidth < current.bandwidth
                && (current.height == 0 || v.height <= current.height));
            self.pending = lower.clone().filter(|(_, v)| v.bandwidth <= budget)
                .max_by_key(|(_, v)| (v.height, v.bandwidth))
                .or_else(|| lower.min_by_key(|(_, v)| v.bandwidth)).map(|(i, _)| i);
            return;
        }
        let higher = choices.filter(|(_, v)| v.bandwidth > current.bandwidth
            && (current.height == 0 || v.height >= current.height))
            .min_by_key(|(_, v)| v.bandwidth);
        let Some((next, tier)) = higher else { self.good = 0; return; };
        // Never start an upshift probe when dual-track buffer is below 2.0s;
        // protect the current tier from bandwidth contention on short-segment live streams.
        let enough = lead.is_some_and(|v| v >= duration.clamp(2 * SECOND, 4 * SECOND));
        // On low-bitrate tiers, tiny segment sizes make raw throughput RTT-bound even on fast links;
        // if downloads finish in <= 25% of segment duration with healthy buffer, allow probing up.
        let fast_margin = cost <= 25 && healthy_lead;
        let safe = (capacity >= tier.bandwidth.saturating_mul(125) / 100
            && capacity >= tier.peak && cost <= 55)
            || fast_margin;
        if !enough || !safe || now < self.earliest_up { self.good = 0; return; }
        self.good = self.good.saturating_add(1);
        if self.good >= 3 { self.pending = Some(next); }
    }

    pub(super) fn is_downshift(&self, variants: &[MasterVariant], current_idx: usize) -> bool {
        let (Some(next_idx), Some(cur)) = (self.pending, variants.get(current_idx)) else { return false; };
        variants.get(next_idx).is_some_and(|next| next.bandwidth < cur.bandwidth)
    }

    pub(super) fn settled(&mut self, now: u64, committed: bool, was_downshift: bool) {
        self.pending = None;
        self.samples = 0;
        self.more = false;
        self.more_listed = false;
        self.tail.clear();
        self.good = 0;
        self.weak = 0;
        self.earliest_up = now.saturating_add(8 * SECOND);
        // A successful upshift never blocks an emergency downshift.
        // A failed downshift retries sooner (2 s) instead of stalling on a high tier for 6 s.
        self.retry_after = if committed {
            now
        } else if was_downshift {
            now.saturating_add(2 * SECOND)
        } else {
            now.saturating_add(6 * SECOND)
        };
    }
}

pub(super) fn sample(m: &mut MediaState, bytes: u64, received: u64) {
    let Some(source) = m.recovery.as_ref() else { return; };
    if !source.has_more || source.phase != MediaRecoveryPhase::Running || source.format_changed
        || source.partial_ts_tail.is_some() { return; }
    let Some(duration) = source.old_rows[0].as_ref().and_then(|row| schedule::nanos(row.duration)) else { return; };
    let lead = source.fact.as_ref().and_then(|fact| {
        let remaining = |kind| {
            let end = startup::output_coverage(m, kind)?.1;
            let time = crate::time::subtract(end, fact.clock).ok()?;
            Some(schedule::nanos(time).unwrap_or(0))
        };
        Some(remaining(MediaKind::Video)?.min(remaining(MediaKind::Audio)?))
    });
    let Some(source) = m.recovery.as_mut() else { return; };
    let elapsed = received.saturating_sub(source.fetch_started_ns);
    source.abr.observe(&source.variants, source.variant_idx, received, bytes, elapsed, duration, lead);
}

pub(super) fn sample_split_fmp4(m: &mut MediaState, bytes: u64, received: u64) {
    let Some(source) = m.recovery.as_ref() else { return; };
    if source.phase != MediaRecoveryPhase::Running || source.format_changed
        || source.abr_boundary.is_some() || source.follow.is_none() || source.variants.len() < 2 { return; }
    let Some(duration) = source.continuous_rows[0].as_ref().and_then(|row| schedule::nanos(row.duration)) else { return; };
    let lead = source.fact.as_ref().and_then(|fact| {
        let remaining = |kind| {
            let end = startup::output_coverage(m, kind)?.1;
            let time = crate::time::subtract(end, fact.clock).ok()?;
            Some(schedule::nanos(time).unwrap_or(0))
        };
        Some(remaining(MediaKind::Video)?.min(remaining(MediaKind::Audio)?))
    });
    let Some(source) = m.recovery.as_mut() else { return; };
    let elapsed = received.saturating_sub(source.fetch_started_ns);
    source.abr.observe(&source.variants, source.variant_idx, received, bytes, elapsed, duration, lead);
}

pub(crate) fn probing(m: &MediaState) -> bool {
    m.recovery.as_ref().is_some_and(|s| s.abr.pending.is_some()
        && s.pending.as_ref().is_some_and(|w| matches!(w.job, Job::PrefetchTsRefresh | Job::PairedMap | Job::PrefetchTsKey | Job::PrefetchTsUnit)))
}

pub(crate) fn playlist(m: &mut MediaState, rows: &[ScheduledPlaylist], hints: schedule::HlsHints, now: u64) -> Result<ScheduledPlaylist, CoreError> {
    let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
    let old = source.old_rows[0].as_ref().ok_or(CoreError::InvalidState)?.clone();
    let aligned = rows.windows(2).enumerate().find(|(_, pair)| {
        let prior = &pair[0];
        let next = &pair[1];
        let dated = source.polls[0].hints.dated_from_start && hints.dated_from_start;
        let close = |left, right| crate::time::subtract(left, right).is_ok_and(|delta|
            u128::from(delta.ticks.unsigned_abs()) * 10 <= u128::from(delta.scale));
        let timeline = !dated || (close(prior.programme_date_time, old.programme_date_time)
            && map_programme(old.programme_date_time, old.duration)
                .is_ok_and(|end| close(next.programme_date_time, end)));
        timeline && prior.sequence == old.sequence && prior.duration == old.duration
            && prior.discontinuity == old.discontinuity && prior.initialization_url.is_empty() == old.initialization_url.is_empty()
            && schedule::is_next_sequence(prior.sequence, next.sequence)
            && next.discontinuity == old.discontinuity && next.initialization_url.is_empty() == old.initialization_url.is_empty()
            && source.ts_queue.front().is_none_or(|queued|
                queued.sequence == next.sequence && queued.duration == next.duration
                && queued.discontinuity == next.discontinuity)
    });
    let Some((pos, pair)) = aligned else {
        let was_downshift = source.abr.is_downshift(&source.variants, source.variant_idx);
        source.abr.settled(now, false, was_downshift);
        source.candidate_rows = [None, None];
        return Ok(old);
    };
    let mut next = pair[1].clone();
    next.programme_date_time = map_programme(old.programme_date_time, old.duration)?;
    source.abr.hints = hints;
    source.abr.tail.clear();
    let trailing = &rows[pos + 2..];
    for item in trailing.iter().take(schedule::lookahead(&next, 6)) {
        let prev = source.abr.tail.back().unwrap_or(&next);
        if !schedule::is_next_sequence(prev.sequence, item.sequence)
            || item.discontinuity < prev.discontinuity
            || !item.same_initialization(prev)
        {
            break;
        }
        let mut entry = item.clone();
        entry.programme_date_time = map_programme(prev.programme_date_time, prev.duration)?;
        source.abr.tail.push_back(entry);
    }
    source.abr.more_listed = trailing.len() > source.abr.tail.len();
    source.abr.more = !next.end_list || !source.abr.tail.is_empty() || source.abr.more_listed;
    source.candidate_rows = [Some(next.clone()), None];
    Ok(next)
}

fn normalized_range(init: &MediaInitialization) -> (VideoDynamicRange, Option<u8>) {
    init.color_info
        .as_ref()
        .map(|c| (c.dynamic_range, c.dolby_vision_profile))
        .unwrap_or((VideoDynamicRange::Sdr, None))
}

pub(crate) fn usable(m: &MediaState, tracks: &crate::ts::DemuxedTs) -> bool {
    let (Some(video), Some(audio)) = (&tracks.video, &tracks.audio) else { return false; };
    if !video.samples.first().is_some_and(|s| s.independent) || audio.samples.is_empty() { return false; }
    m.inits.iter().any(|old| old.kind == MediaKind::Video && old.codec == video.init.codec
        && normalized_range(old) == normalized_range(&video.init))
        && m.inits.iter().any(|old| old.kind == MediaKind::Audio && old.codec == audio.init.codec
            && old.sample_rate == audio.init.sample_rate && old.channels == audio.init.channels
            && old.configuration_digest == audio.init.configuration_digest)
}

/// Discontinuity/SSAI ad-splice boundaries may carry a fresh encoder's AAC
/// AudioSpecificConfig or omit SDR VUI tags while keeping compatible codec,
/// dynamic range, sample rate, and channel count. `publish_muxed_demuxed`
/// updates `m.inits` and flags `format_changed` so the renderer registers the
/// updated format descriptions cleanly without tearing down the session.
pub(crate) fn discontinuity_usable(m: &MediaState, tracks: &crate::ts::DemuxedTs) -> bool {
    let (Some(video), Some(audio)) = (&tracks.video, &tracks.audio) else { return false; };
    if !video.samples.first().is_some_and(|s| s.independent) || audio.samples.is_empty() { return false; }
    m.inits.iter().any(|old| old.kind == MediaKind::Video && old.codec == video.init.codec
        && normalized_range(old) == normalized_range(&video.init))
        && m.inits.iter().any(|old| old.kind == MediaKind::Audio && old.codec == audio.init.codec
            && old.sample_rate == audio.init.sample_rate && old.channels == audio.init.channels)
}

pub(crate) fn settle(m: &mut MediaState, now: u64, commit: bool) -> Result<(), CoreError> {
    let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
    m.pending_pair = None;
    let index = source.abr.pending.ok_or(CoreError::InvalidState)?;
    let (_, row) = m.playlists.iter_mut().find(|(k, _)| *k == MediaKind::Video)
        .ok_or(CoreError::InvalidState)?;
    let was_downshift = source.abr.is_downshift(&source.variants, source.variant_idx);
    if commit {
        m.selected = Some(source.variants[index].selected.clone());
        source.variant_idx = index;
        source.old_rows = [Some(row.clone()), Some(row.clone())];
        source.ts_queue = std::mem::take(&mut source.abr.tail);
        source.ts_more_listed = source.abr.more_listed;
        source.has_more = source.abr.more || !source.ts_queue.is_empty() || source.ts_more_listed;
        source.polls = Default::default();
        source.polls[0].hints = source.abr.hints;
        let latest = source.ts_queue.back().unwrap_or(row);
        source.polls[0].record(latest, now);
    } else {
        *row = source.old_rows[0].as_ref().ok_or(CoreError::InvalidState)?.clone();
    }
    source.abr.settled(now, commit, was_downshift);
    m.reaccount();
    Ok(())
}

#[cfg(test)]
#[test]
fn warm_start_caps_first_ts_rendition_and_allows_buffered_upshift() {
    let variants = crate::source::master_variants(br#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=6400000,RESOLUTION=1920x1080,CODECS="avc1.640028,mp4a.40.2"
high.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2500000,RESOLUTION=1280x720,CODECS="avc1.640028,mp4a.40.2"
mid.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=768x432,CODECS="avc1.640028,mp4a.40.2"
low.m3u8
"#, "https://source.invalid/master.m3u8").unwrap();
    assert_eq!(initial(&variants, Some(6_400_000)), 1);
    assert_eq!(initial(&variants, Some(1_000_000)), 2);
    assert_eq!(initial(&variants, None), 2);
    let mut engine = Controller::default();
    for i in 1..=3 {
        engine.observe(&variants, 1, i * 4 * SECOND, 1_500_000, SECOND / 4, 4 * SECOND, Some(4 * SECOND));
    }
    assert_eq!(engine.pending, Some(0));
}

#[cfg(test)]
#[test]
fn split_fmp4_startup_picks_lower_tier_within_same_audio_group() {
    let variants = crate::source::master_variants(br#"#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="aud",NAME="Main",DEFAULT=YES,URI="audio.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=8000000,RESOLUTION=1920x1080,CODECS="avc1.640028,mp4a.40.2",AUDIO="aud"
v1080.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2800000,RESOLUTION=1280x720,CODECS="avc1.64001f,mp4a.40.2",AUDIO="aud"
v720.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=960x540,CODECS="avc1.4d401f,mp4a.40.2",AUDIO="aud"
v540.m3u8
"#, "https://source.invalid/master.m3u8").unwrap();
    assert_eq!(initial(&variants, None), 2);
    assert_eq!(initial(&variants, Some(1_500_000)), 2);
}

#[cfg(test)]
#[test]
fn split_fmp4_prefers_aac_for_the_same_video_ladder() {
    let master = r#"#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="aac",NAME="Main",DEFAULT=YES,URI="audio-aac.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="ac3",NAME="Surround",DEFAULT=YES,URI="audio-ac3.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=8223601,RESOLUTION=1920x1080,CODECS="avc1.64002a,ac-3",AUDIO="ac3"
v1080.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=8001098,RESOLUTION=1920x1080,CODECS="avc1.64002a,mp4a.40.2",AUDIO="aac"
v1080.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1491497,RESOLUTION=768x432,CODECS="avc1.64001e,ac-3",AUDIO="ac3"
v432.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1268994,RESOLUTION=768x432,CODECS="avc1.64001e,mp4a.40.2",AUDIO="aac"
v432.m3u8
"#;
    let parse = |s: &str| crate::source::master_variants(s.as_bytes(), "https://source.invalid/master.m3u8").unwrap();
    let variants = parse(master);
    assert!(variants[0].selected.audio.ends_with("/audio-aac.m3u8"));
    assert_eq!(variants.len(), 4);
    for hint in [None, Some(1_500_000)] {
        let selected = &variants[initial(&variants, hint)].selected;
        assert!(selected.video.ends_with("/v432.m3u8"));
        assert!(selected.audio.ends_with("/audio-aac.m3u8"));
    }

    let distinct = master.replacen("v1080.m3u8", "surround-v1080.m3u8", 1);
    assert!(parse(&distinct)[0].selected.audio.ends_with("/audio-ac3.m3u8"));

    let he_aac = master.replace("mp4a.40.2", "mp4a.40.5");
    assert!(parse(&he_aac)[0].selected.audio.ends_with("/audio-ac3.m3u8"));

    let eac3 = master.replace(",ac-3", ",ec-3");
    assert!(parse(&eac3)[0].selected.audio.ends_with("/audio-aac.m3u8"));
}

#[cfg(test)]
#[test]
fn downshift_detection_and_short_retry_cooldown() {
    let variants = crate::source::master_variants(br#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=6400000,RESOLUTION=1920x1080,CODECS="avc1.640028,mp4a.40.2"
high.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2500000,RESOLUTION=1280x720,CODECS="avc1.640028,mp4a.40.2"
mid.m3u8
"#, "https://source.invalid/master.m3u8").unwrap();
    let mut engine = Controller::default();
    engine.pending = Some(1);
    assert!(engine.is_downshift(&variants, 0));
    engine.settled(10 * SECOND, false, true);
    assert_eq!(engine.retry_after, 12 * SECOND);
    engine.pending = Some(0);
    assert!(!engine.is_downshift(&variants, 1));
    engine.settled(20 * SECOND, false, false);
    assert_eq!(engine.retry_after, 26 * SECOND);
}

#[cfg(test)]
#[test]
fn split_fmp4_dynamic_abr_downshifts_on_slow_segments_and_upshifts_on_fast() {
    let variants = crate::source::master_variants(br#"#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="aud",NAME="Main",DEFAULT=YES,URI="audio.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=8000000,RESOLUTION=1920x1080,CODECS="avc1.640028,mp4a.40.2",AUDIO="aud"
v1080.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2800000,RESOLUTION=1280x720,CODECS="avc1.64001f,mp4a.40.2",AUDIO="aud"
v720.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=960x540,CODECS="avc1.4d401f,mp4a.40.2",AUDIO="aud"
v540.m3u8
"#, "https://source.invalid/master.m3u8").unwrap();
    let mut engine = Controller::default();
    // Simulate severe slowdown on 720p (tier 1): 4s segment takes 6.5s -> urgent downshift to 540p (tier 2)
    engine.observe(&variants, 1, 10 * SECOND, 700_000, 6_500_000_000, 4 * SECOND, Some(SECOND));
    assert_eq!(engine.pending, Some(2));
    engine.settled(11 * SECOND, true, true);
    // Simulate fast recovery on 540p (tier 2) -> upshift back to 720p (tier 1)
    for i in 1..=3 {
        engine.observe(&variants, 2, (20 + i * 4) * SECOND, 600_000, SECOND / 4, 4 * SECOND, Some(4 * SECOND));
    }
    assert_eq!(engine.pending, Some(1));
}

#[cfg(test)]
#[test]
fn stalled_video_recovers_on_a_compatible_lower_rendition() {
    let variants = crate::source::master_variants(br#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=960x540,CODECS="avc1.64001f,mp4a.40.2"
current.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=650000,RESOLUTION=640x360,CODECS="avc1.64001e,mp4a.40.2"
safe.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=250000,RESOLUTION=320x180,CODECS="hvc1.1.6.L93.B0,mp4a.40.2"
incompatible.m3u8
"#, "https://source.invalid/master.m3u8").unwrap();
    assert_eq!(recovery_rate(&variants, 0), Some(650_000));
    assert_eq!(variants[initial(&variants, Some(650_000))].bandwidth, 650_000);
    assert_eq!(recovery_rate(&variants, 1), None);
}

#[cfg(test)]
#[test]
fn discontinuity_normalizes_sdr_and_allows_compatible_audio_config_change() {
    let mk_init = |kind: MediaKind, codec: MediaCodec, color: Option<VideoColorInfo>, cfg_digest: u8, sr: u32, ch: u32| {
        MediaInitialization {
            digest: vec![cfg_digest; 4],
            kind,
            codec,
            track_id: if kind == MediaKind::Video { 1 } else { 2 },
            timescale: 90_000,
            default_duration: 0,
            default_size: 0,
            default_flags: 0,
            nal_length_bytes: if kind == MediaKind::Video { 4 } else { 0 },
            width: if kind == MediaKind::Video { 768 } else { 0 },
            height: if kind == MediaKind::Video { 432 } else { 0 },
            sample_rate: sr,
            channels: ch,
            configuration: vec![cfg_digest],
            configuration_digest: vec![cfg_digest; 4],
            color_info: color,
        }
    };
    let sdr_vui = VideoColorInfo {
        dynamic_range: VideoDynamicRange::Sdr,
        primaries: 1,
        transfer: 1,
        matrix: 1,
        full_range: false,
        dolby_vision_profile: None,
        dolby_vision_config: None,
        mastering_display: None,
        content_light_level: None,
    };
    let hdr_vui = VideoColorInfo { dynamic_range: VideoDynamicRange::Hdr10, transfer: 16, ..sdr_vui.clone() };
    let v_sdr = mk_init(MediaKind::Video, MediaCodec::H264, Some(sdr_vui), 1, 0, 0);
    let v_none = mk_init(MediaKind::Video, MediaCodec::H264, None, 2, 0, 0);
    let v_hdr = mk_init(MediaKind::Video, MediaCodec::H264, Some(hdr_vui), 3, 0, 0);
    assert_eq!(normalized_range(&v_sdr), normalized_range(&v_none));
    assert_ne!(normalized_range(&v_sdr), normalized_range(&v_hdr));

    let sample = |ordinal: u32, pts: i64, independent: bool| ParsedSample {
        ordinal, fragment: 0, run: 0, offset: 0, length: 16, pts, dts: pts, duration: 3000,
        flags: 0, independent, digest: Vec::new(),
    };
    let mut demuxed = crate::ts::DemuxedTs {
        video: Some(crate::ts::DemuxedTrack {
            init: v_none,
            payload: vec![0u8; 48].into_boxed_slice(),
            samples: vec![sample(0, 90_000, false), sample(1, 93_000, true), sample(2, 96_000, false)],
            anchor: RationalTime { ticks: 90_000, scale: 90_000, epoch: 0 },
        }),
        audio: Some(crate::ts::DemuxedTrack {
            init: mk_init(MediaKind::Audio, MediaCodec::Aac, None, 9, 48_000, 2),
            payload: vec![0u8; 48].into_boxed_slice(),
            samples: vec![sample(0, 89_000, true), sample(1, 93_000, true)],
            anchor: RationalTime { ticks: 89_000, scale: 90_000, epoch: 0 },
        }),
    };
    crate::media::trim_to_first_idr(&mut demuxed);
    let v = demuxed.video.as_ref().unwrap();
    assert_eq!(v.samples.len(), 2);
    assert!(v.samples[0].independent);
    assert_eq!(v.samples[0].ordinal, 0);
    assert_eq!(v.anchor.ticks, 93_000);
    let a = demuxed.audio.as_ref().unwrap();
    assert_eq!(a.samples.len(), 1);
    assert_eq!(a.anchor.ticks, 93_000);
}
