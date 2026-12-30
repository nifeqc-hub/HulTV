//! Optional WebVTT renditions on the active TVE timeline. No A/V fetches or timers.
use super::{
    Binding, MAX_BYTES,
    source::{Snapshot, Track, language_code},
    time::{Map, WebVtt},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use url::Url;

const MAX_RESPONSE_BYTES: usize = 131_072;

#[derive(Deserialize)]
struct Rendition {
    name: String,
    language: String,
    url: String,
    forced: bool,
}
#[derive(Deserialize)]
struct Source {
    tracks: Vec<Rendition>,
    revision: u64,
    epoch: u64,
    anchor_us: i64,
    anchor_ticks: u64,
}

type Choice = (String, usize, Option<usize>);
fn catalog(raw: &str) -> Result<(Source, Vec<Choice>), &'static str> {
    if raw.len() > 40960 {
        return Err("invalidCue");
    }
    let source: Source = serde_json::from_str(raw).map_err(|_| "invalidCue")?;
    if source.tracks.len() > 24 || source.anchor_ticks >= 1 << 33 {
        return Err("invalidCue");
    }
    let mut choices = Vec::new();
    let mut zh = Vec::new();
    let mut en = Vec::new();
    for (i, t) in source.tracks.iter().enumerate() {
        if t.forced || t.url.len() > 8192 || t.name.len() > 160 || t.language.len() > 64 {
            continue;
        }
        let Ok(url) = Url::parse(&t.url) else {
            continue;
        };
        if !matches!(url.scheme(), "https" | "http")
            || !url.username().is_empty()
            || url.password().is_some()
            || !url.has_host()
        {
            continue;
        }
        match language_code(&t.language).as_str() {
            "zh" => zh.push(i),
            "en" => en.push(i),
            _ => {}
        }
        choices.push((t.name.clone(), i, None));
    }
    for &a in &zh {
        for &b in &en {
            if choices.len() >= 48 {
                break;
            }
            choices.push((
                format!("{} + {}", source.tracks[a].name, source.tracks[b].name),
                a,
                Some(b),
            ));
        }
    }
    Ok((source, choices))
}

pub(crate) fn options(raw: &str) -> Result<Value, &'static str> {
    let (src, choices) = catalog(raw)?;
    let languages: Vec<_> = choices
        .iter()
        .map(|(_, a, b)| {
            let first = &src.tracks[*a].language;
            match b {
                Some(i) => format!("{}+{}", first, src.tracks[*i].language),
                None => first.clone(),
            }
        })
        .collect();
    Ok(
        json!({"caption_languages":languages,"caption_names":choices.into_iter().map(|c|c.0).collect::<Vec<_>>(),
        "caption_revision":src.revision,"caption_epoch":src.epoch}),
    )
}

#[derive(Deserialize)]
pub(super) struct Poll {
    now_ms: u64,
    position_us: i64,
    #[serde(default)]
    completed: Vec<Completion>,
}
#[derive(Deserialize)]
struct Completion {
    id: u64,
    body: String,
}
#[derive(Clone, PartialEq)]
struct Segment {
    sequence: u64,
    url: String,
}
struct QueuedSegment {
    segment: Segment,
    failures: u8,
    ready_ms: u64,
}
struct Lane {
    manifest: Url,
    language: String,
    queue: VecDeque<QueuedSegment>,
    recent: VecDeque<Segment>,
    pending: Option<(u64, Option<QueuedSegment>)>,
    refresh: Option<u64>,
    cues: Vec<Track>,
    playlist_failures: u8,
    unusable_reason: Option<&'static str>,
}

impl Lane {
    fn remember(&mut self, segment: Segment) {
        self.recent.push_back(segment);
        if self.recent.len() > 32 {
            self.recent.pop_front();
        }
    }

    fn failed(&mut self, mut queued: QueuedSegment, now: u64) {
        // A live gap must not hold up a newer available segment. Give a
        // transient miss one retry, while keeping VOD ordered and bounded.
        let (retries, backoff) = if self.refresh.is_some() {
            (1, 500)
        } else {
            (2, 2500)
        };
        if queued.failures >= retries {
            self.remember(queued.segment);
        } else {
            queued.failures += 1;
            queued.ready_ms = now.saturating_add(backoff);
            self.queue.push_front(queued);
        }
    }

    fn update_playlist(&mut self, body: &str, epoch: u64, now: u64) {
        let (parts, refresh) = match playlist(&self.manifest, body, epoch) {
            PlaylistOutcome::Ok(parts, refresh) => {
                self.playlist_failures = 0;
                self.unusable_reason = None;
                (parts, refresh)
            }
            PlaylistOutcome::Unsupported(reason) => {
                self.unusable_reason = Some(reason);
                // Only the playlist backs off. Previously queued media can proceed.
                self.refresh = Some(now.saturating_add(2500));
                return;
            }
            PlaylistOutcome::Invalid => {
                self.playlist_failures = self.playlist_failures.saturating_add(1);
                if self.cues.is_empty()
                    && self.queue.is_empty()
                    && self.recent.is_empty()
                    && self.playlist_failures >= 2
                {
                    self.unusable_reason = Some("playlist_fetch_failed");
                }
                // Only the playlist backs off. Previously queued media can proceed.
                self.refresh = Some(now.saturating_add(2500));
                return;
            }
        };
        self.refresh = refresh.map(|ms| now.saturating_add(ms));
        // Keep retry budgets across overlapping live windows. Discard expired
        // requests and allow a replacement URL for the same media sequence.
        self.queue = parts
            .into_iter()
            .filter(|s| !self.recent.contains(s))
            .map(|segment| {
                self.queue
                    .iter()
                    .position(|q| q.segment == segment)
                    .and_then(|index| self.queue.remove(index))
                    .unwrap_or(QueuedSegment {
                        segment,
                        failures: 0,
                        ready_ms: 0,
                    })
            })
            .collect();
    }

    fn next_segment(&mut self, now: u64, enough: bool) -> Option<QueuedSegment> {
        if self.refresh.is_none() {
            if enough || self.queue.front()?.ready_ms > now {
                return None;
            }
            return self.queue.pop_front();
        }
        // A newer segment may have filled the lookahead while an earlier
        // one was backing off. The latter still gets its chance to recover.
        let index = self
            .queue
            .iter()
            .position(|q| q.ready_ms <= now && (!enough || q.failures > 0))?;
        self.queue.remove(index)
    }
}
pub(super) struct Reader {
    anchor: WebVtt,
    lanes: Vec<Lane>,
    next: u64,
    epoch: u64,
}

impl Reader {
    pub fn new(raw: &str, b: Binding) -> Result<Self, &'static str> {
        let (src, choices) = catalog(raw)?;
        if b.source_revision != src.revision || b.epoch != src.epoch {
            return Err("staleSubtitle");
        }
        let (_, first, second) = choices.get(b.track as usize).ok_or("invalidCue")?;
        let mut lanes = Vec::new();
        for i in [Some(*first), *second].into_iter().flatten() {
            let t = &src.tracks[i];
            lanes.push(Lane {
                manifest: Url::parse(&t.url).map_err(|_| "invalidCue")?,
                language: t.language.clone(),
                queue: VecDeque::new(),
                recent: VecDeque::new(),
                pending: None,
                refresh: Some(0),
                cues: vec![],
                playlist_failures: 0,
                unusable_reason: None,
            });
        }
        Ok(Self {
            anchor: WebVtt {
                anchor_us: src.anchor_us,
                anchor_ticks: src.anchor_ticks,
                map: None,
            },
            epoch: src.epoch,
            lanes,
            next: 0,
        })
    }
    pub fn poll(
        &mut self,
        p: Poll,
        translation: &mut super::translation::Overlay,
    ) -> Result<Value, &'static str> {
        let now = p.now_ms;
        let pos = p.position_us;
        let mut fetch = vec![];
        let mut delay = 500;
        for lane in &mut self.lanes {
            lane.cues.retain(|c| c.end_us.is_some_and(|end| end > pos));
            if let Some((id, _)) = &lane.pending
                && let Some(reply) = p.completed.iter().find(|r| r.id == *id)
            {
                let (_, segment) = lane.pending.take().unwrap();
                let body = if reply.body.len() <= MAX_RESPONSE_BYTES {
                    reply.body.as_str()
                } else {
                    ""
                };
                if let Some(queued) = segment {
                    if body.is_empty() {
                        lane.failed(queued, now);
                    } else {
                        lane.remember(queued.segment);
                        for cue in parse_vtt(body, self.anchor, &lane.language) {
                            if cue.end_us.unwrap_or(0) > pos && !lane.cues.contains(&cue) {
                                lane.cues.push(cue);
                            }
                        }
                        lane.cues.sort_by_key(|c| c.start_us);
                        coalesce_rolling_cues(&mut lane.cues, pos);
                        lane.cues.truncate(96);
                    }
                } else {
                    lane.update_playlist(body, self.epoch, now);
                }
            }
            if lane.pending.is_none() {
                let enough = lane
                    .cues
                    .last()
                    .and_then(|c| c.end_us)
                    .is_some_and(|end| end > pos.saturating_add(12_000_000))
                    || lane.cues.len() >= 64;
                let refresh = lane.refresh.is_some_and(|deadline| now >= deadline);
                let segment = if refresh {
                    None
                } else {
                    lane.next_segment(now, enough)
                };
                if refresh || segment.is_some() {
                    self.next += 1;
                    let url = segment
                        .as_ref()
                        .map_or(lane.manifest.as_str(), |s| &s.segment.url);
                    fetch.push(json!({"id":self.next,"url":url}));
                    lane.pending = Some((self.next, segment));
                }
            }
            for c in &lane.cues {
                for edge in [c.start_us, c.end_us]
                    .into_iter()
                    .flatten()
                    .filter(|e| *e > pos)
                {
                    delay = delay.min((edge.saturating_sub(pos) / 1000).max(10));
                }
            }
        }
        let mut main = self.lanes[0].cues.iter().filter(|c| c.active(pos));
        let mut primary = main.next().cloned();
        let mut secondary: Vec<_> = if main.next().is_none() {
            self.lanes
                .get(1)
                .into_iter()
                .flat_map(|l| l.cues.iter())
                .filter(|c| c.active(pos))
                .take(2)
                .cloned()
                .collect()
        } else {
            vec![]
        };
        // Voice labels can be localized independently in each rendition.
        // They constrain rolling merges, not pairing across renditions.
        if self.lanes.len() == 2 {
            for cue in primary.iter_mut().chain(&mut secondary) {
                cue.speaker = None;
            }
        }
        let frame = Snapshot {
            sequence: self.next,
            callback: None,
            position_us: Some(pos),
            primary,
            secondary,
        };
        let rows = frame
            .rows(translation.enabled())
            .unwrap_or(super::source::Rows::Empty);
        let mut output = json!({"caption_fetch":fetch,"caption_wait":delay});
        if !self.lanes.is_empty() && self.lanes.iter().all(|l| l.unusable_reason.is_some()) {
            output["caption_track_unusable"] = json!(true);
            output["caption_track_reason"] =
                json!(self.lanes[0].unusable_reason.unwrap_or("unusable"));
        }
        translation.snapshot(&frame, rows, self.lanes.len() == 2, &mut output);
        if self.lanes.len() == 1 && translation.enabled() {
            let next = self.lanes[0]
                .cues
                .iter()
                .find(|c| c.start_us.is_some_and(|s| s > pos) && frame.primary.as_ref() != Some(*c))
                .filter(|c| {
                    let Some((start, end)) = c.start_us.zip(c.end_us) else {
                        return false;
                    };
                    start <= pos.saturating_add(1_500_000)
                        && end.saturating_sub(start) >= super::translation::MIN_WINDOW_US
                });
            translation.anticipate(next, &mut output);
        }
        Ok(output)
    }
}

enum PlaylistOutcome {
    Ok(Vec<Segment>, Option<u64>),
    Unsupported(&'static str),
    Invalid,
}

fn playlist(base: &Url, body: &str, epoch: u64) -> PlaylistOutcome {
    let mut lines = body.trim_start_matches('\u{feff}').lines().map(str::trim);
    if lines.next() != Some("#EXTM3U") {
        return PlaylistOutcome::Invalid;
    }
    let (mut msn, mut dsn, mut refresh, mut end, mut gap, mut ext) =
        (0u64, 0u64, 3000, false, false, false);
    let mut parts = Vec::new();
    let vod = body.lines().any(|s| s.trim() == "#EXT-X-ENDLIST");
    let mut bytes = 0;
    for line in lines {
        if let Some(n) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            let Ok(v) = n.parse() else {
                return PlaylistOutcome::Invalid;
            };
            msn = v;
        } else if let Some(n) = line.strip_prefix("#EXT-X-DISCONTINUITY-SEQUENCE:") {
            let Ok(v) = n.parse() else {
                return PlaylistOutcome::Invalid;
            };
            dsn = v;
        } else if line == "#EXT-X-DISCONTINUITY" {
            let Some(v) = dsn.checked_add(1) else {
                return PlaylistOutcome::Invalid;
            };
            dsn = v;
        } else if let Some(n) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            let Ok(v) = n.parse::<u64>() else {
                return PlaylistOutcome::Invalid;
            };
            refresh = v.clamp(2, 20) * 500;
        } else if line == "#EXT-X-ENDLIST" {
            end = true;
        } else if line == "#EXT-X-GAP" {
            gap = true;
        } else if line.starts_with("#EXTINF:") {
            ext = true;
        } else if line.starts_with("#EXT-X-KEY:") {
            return PlaylistOutcome::Unsupported("encrypted_playlist");
        } else if line.starts_with("#EXT-X-MAP:") || line.starts_with("#EXT-X-BYTERANGE:") {
            return PlaylistOutcome::Unsupported("unsupported_playlist");
        } else if !line.is_empty() && !line.starts_with('#') {
            if !ext {
                return PlaylistOutcome::Invalid;
            }
            if dsn == epoch && !gap {
                let Ok(u) = base.join(line) else {
                    return PlaylistOutcome::Invalid;
                };
                if u.origin() != base.origin()
                    || u.scheme() != base.scheme()
                    || !u.username().is_empty()
                    || u.password().is_some()
                    || u.fragment().is_some()
                    || u.as_str().len() > 8192
                {
                    return PlaylistOutcome::Invalid;
                }
                if vod {
                    bytes += u.as_str().len();
                    if bytes > 262144 || parts.len() >= 1024 {
                        return PlaylistOutcome::Invalid;
                    }
                } else if parts.len() == 4 {
                    parts.remove(0);
                }
                parts.push(Segment {
                    sequence: msn,
                    url: u.into(),
                });
            }
            let Some(v) = msn.checked_add(1) else {
                return PlaylistOutcome::Invalid;
            };
            msn = v;
            gap = false;
            ext = false;
        }
    }

    PlaylistOutcome::Ok(parts, (!end).then_some(refresh))
}

fn stamp(s: &str) -> Option<i64> {
    let (time, ms) = s.split_once('.')?;
    if ms.len() != 3 || !ms.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut it = time.rsplit(':');
    let sec = it.next()?.parse::<i64>().ok()?;
    let min = it.next()?.parse::<i64>().ok()?;
    let hr = it.next().unwrap_or("0").parse::<i64>().ok()?;
    if it.next().is_some()
        || !(0..60).contains(&sec)
        || !(0..60).contains(&min)
        || !(0..100000).contains(&hr)
    {
        return None;
    }
    Some(((hr * 60 + min) * 60 + sec) * 1_000_000 + ms.parse::<i64>().ok()? * 1000)
}
fn plain(s: &str) -> String {
    let mut text = String::new();
    let mut tag = false;
    for c in s.chars() {
        if c == '<' {
            tag = true;
        } else if tag && c == '>' {
            tag = false;
        } else if !tag {
            text.push(c);
        }
    }
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

fn voice(content: &str) -> Option<u64> {
    let mut names = content.split('<').skip(1).filter_map(|tag| {
        let (open, _) = tag.split_once('>')?;
        let (name, speaker) = open.split_once(char::is_whitespace)?;
        (name == "v" || name.starts_with("v.")).then_some(speaker.trim())
    });
    let name = names.next()?;
    if name.is_empty() || names.any(|other| other != name) {
        return Some(0);
    }
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    Some(hasher.finish().max(1))
}

fn parse_vtt(raw: &str, mut anchor: WebVtt, lang: &str) -> Vec<Track> {
    let text = raw
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut blocks = text.split("\n\n");
    let Some(header) = blocks.next() else {
        return vec![];
    };
    if header.split_whitespace().next() != Some("WEBVTT") {
        return vec![];
    }
    for l in header.lines() {
        if let Some(fields) = l.trim().strip_prefix("X-TIMESTAMP-MAP=") {
            let mut parts = fields.split(',').map(str::trim);
            let Some(local_us) = parts.clone().find_map(|s| stamp(s.strip_prefix("LOCAL:")?))
            else {
                return vec![];
            };
            let Some(mpegts) = parts.find_map(|s| s.strip_prefix("MPEGTS:")?.parse().ok()) else {
                return vec![];
            };
            anchor.map = Some(Map { local_us, mpegts });
        }
    }
    blocks
        .filter_map(|block| {
            let mut lines = block.trim().lines();
            let mut timing = lines.next()?;
            if timing.starts_with("NOTE") || timing == "STYLE" || timing == "REGION" {
                return None;
            }
            if !timing.contains("-->") {
                timing = lines.next()?;
            }
            let (a, b) = timing.split_once("-->")?;
            let (start, end) =
                anchor.interval(stamp(a.trim())?, stamp(b.split_whitespace().next()?)?)?;
            let content = lines.collect::<Vec<_>>().join("\n");
            if content.is_empty() || content.len() > MAX_BYTES {
                return None;
            }
            let text = plain(&content);
            if text.trim().is_empty() {
                return None;
            }
            Some(Track {
                text,
                language: lang.to_owned(),
                start_us: Some(start),
                end_us: Some(end),
                speaker: voice(&content),
            })
        })
        .take(128)
        .collect()
}

fn flat_text(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_bilingual_pair(text: &str) -> bool {
    let mut parts = text.lines().map(str::trim).filter(|s| !s.is_empty());
    let (Some(a), Some(b), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let han = |s: &str| {
        s.chars()
            .any(|c| matches!(c, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{2fa1f}'))
    };
    let latin = |s: &str| {
        s.chars().any(|c| c.is_ascii_alphabetic())
            && s.chars()
                .all(|c| !c.is_alphabetic() || c.is_ascii_alphabetic())
    };
    (han(a) && latin(b)) || (latin(a) && han(b))
}

fn ends_sentence(s: &str) -> bool {
    let core = s.trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'' | '\u{201d}' | '\u{2019}' | ')' | ']')
    });
    let Some(last) = core.chars().next_back() else {
        return false;
    };
    if matches!(last, '?' | '!' | '\u{3002}' | '\u{ff1f}' | '\u{ff01}') {
        return true;
    }
    if last != '.' {
        return false;
    }
    let word = core
        .rsplit(|c: char| !c.is_ascii_alphabetic() && c != '.')
        .next()
        .unwrap_or("");
    !matches!(
        word,
        "Mr." | "Mrs." | "Ms." | "Dr." | "Prof." | "Jr." | "Sr." | "St." | "vs." | "etc."
    ) && !(word.ends_with('.')
        && word
            .split_terminator('.')
            .all(|part| part.len() == 1 && part.as_bytes()[0].is_ascii_alphabetic()))
}

fn split_first_sentence(s: &str) -> Option<(String, String)> {
    let bytes = s.as_bytes();
    for (idx, ch) in s.char_indices() {
        if !matches!(ch, '.' | '?' | '!' | '\u{3002}' | '\u{ff1f}' | '\u{ff01}') {
            continue;
        }
        let end = idx + ch.len_utf8();
        let left = s[..end].trim();
        let right = s[end..].trim();
        if right.is_empty() || !ends_sentence(left) {
            continue;
        }
        if ch == '.' && bytes.get(end).is_some_and(|b| !b.is_ascii_whitespace()) {
            continue;
        }
        return Some((left.to_owned(), right.to_owned()));
    }
    None
}

fn word_overlap_delta(prev: &str, next: &str) -> Option<String> {
    let pw: Vec<&str> = prev.split_whitespace().collect();
    let nw: Vec<&str> = next.split_whitespace().collect();
    let max_k = pw.len().min(nw.len());
    for k in (1..=max_k).rev() {
        let matched = pw[pw.len() - k..]
            .iter()
            .zip(&nw[..k])
            .all(|(a, b)| a.eq_ignore_ascii_case(b));
        if matched {
            return Some(nw[k..].join(" "));
        }
    }
    None
}

fn same_rolling_speaker(a: &Track, b: &Track) -> bool {
    let dialogue = |text: &str| {
        text.lines().any(|line| {
            let line = line.trim_start();
            line.starts_with("- ") || line.starts_with("\u{2014} ")
        })
    };
    a.language == b.language
        && a.speaker == b.speaker
        && a.speaker != Some(0)
        && !dialogue(&a.text)
        && !dialogue(&b.text)
}

// Coalesce rolling / progressive broadcast WebVTT cues (where consecutive cues
// share a prefix or rolling suffix-prefix line overlap) into complete sentence
// cues before they reach the playhead, while leaving non-rolling tracks intact.
fn coalesce_rolling_cues(cues: &mut Vec<Track>, pos: i64) {
    if cues.len() < 2 {
        return;
    }
    let mut out: Vec<Track> = Vec::with_capacity(cues.len());
    let mut incoming = cues.drain(..).peekable();
    while let Some(mut next) = incoming.next() {
        if is_bilingual_pair(&next.text) {
            out.push(next);
            continue;
        }
        let token = next.text.trim();
        if let Some(following) = incoming.peek()
            && let (Some(start), Some(end), Some(following_start)) =
                (next.start_us, next.end_us, following.start_us)
            && start > pos
            && end.saturating_sub(start) <= 1_500_000
            && following_start >= start
            && following_start <= end.saturating_add(300_000)
            && same_rolling_speaker(&next, following)
            && !is_bilingual_pair(&following.text)
            && token.split_whitespace().count() == 1
            && !ends_sentence(token)
            && following
                .text
                .trim_start()
                .strip_prefix(token)
                .is_some_and(|rest| {
                    rest.starts_with(char::is_whitespace) && !rest.trim().is_empty()
                })
        {
            continue;
        }
        let Some(prev) = out.last_mut() else {
            out.push(next);
            continue;
        };
        if is_bilingual_pair(&prev.text) || !same_rolling_speaker(prev, &next) {
            out.push(next);
            continue;
        }
        let (Some(p_start), Some(p_end), Some(n_start), Some(n_end)) =
            (prev.start_us, prev.end_us, next.start_us, next.end_us)
        else {
            out.push(next);
            continue;
        };
        if n_start > p_end.saturating_add(500_000) {
            out.push(next);
            continue;
        }
        let p_flat = flat_text(&prev.text);
        let n_flat = flat_text(&next.text);
        if p_flat.is_empty() || n_flat.is_empty() {
            out.push(next);
            continue;
        }
        // Case 0: identical rolling refresh (only when overlapping or incomplete;
        // preserve distinct back-to-back complete utterances like "Again." / "Again.").
        if p_flat.eq_ignore_ascii_case(&n_flat) {
            if !ends_sentence(&p_flat) || n_start < p_end {
                prev.end_us = Some(p_end.max(n_end));
                continue;
            }
            out.push(next);
            continue;
        }
        // Case 1: progressive prefix growth (e.g. "less than" -> "less than half the").
        let prefix_rest = if n_flat.len() > p_flat.len()
            && n_flat.is_char_boundary(p_flat.len())
            && n_flat[..p_flat.len()].eq_ignore_ascii_case(&p_flat)
        {
            let tail = &n_flat[p_flat.len()..];
            (tail.starts_with(char::is_whitespace) || tail.starts_with([',', '.', '?', '!']))
                .then(|| tail.trim())
        } else {
            None
        };
        if let Some(rest) = prefix_rest {
            if ends_sentence(&p_flat) {
                if !rest.is_empty() {
                    let single_unfinished =
                        rest.split_whitespace().count() == 1 && !ends_sentence(rest);
                    let continued_by_next = single_unfinished
                        && incoming.peek().is_some_and(|following| {
                            same_rolling_speaker(&next, following)
                                && !is_bilingual_pair(&following.text)
                                && following
                                    .start_us
                                    .is_some_and(|fs| fs <= n_end.saturating_add(500_000))
                                && {
                                    let f_flat = flat_text(&following.text);
                                    f_flat.len() > rest.len()
                                        && (f_flat.to_ascii_lowercase().starts_with(&format!(
                                            "{} ",
                                            rest.to_ascii_lowercase()
                                        )) || f_flat
                                            .to_ascii_lowercase()
                                            .contains(&format!(" {} ", rest.to_ascii_lowercase())))
                                }
                        });
                    if continued_by_next {
                        continue;
                    }
                    if n_start > p_start {
                        prev.end_us = Some(p_end.min(n_start));
                    }
                    next.text = rest.to_owned();
                    out.push(next);
                }
                continue;
            }
            if p_start > pos && n_flat.len() <= 140 && n_end.saturating_sub(p_start) <= 6_500_000 {
                prev.text = n_flat;
                prev.end_us = Some(p_end.max(n_end));
                continue;
            }
            if n_start > p_start {
                prev.end_us = Some(p_end.min(n_start));
            }
            out.push(next);
            continue;
        }
        // Case 2: rolling window suffix-prefix word overlap.
        if let Some(delta) = word_overlap_delta(&p_flat, &n_flat) {
            if delta.is_empty() {
                if p_start > pos {
                    prev.end_us = Some(p_end.max(n_end));
                }
                continue;
            }
            if !ends_sentence(&p_flat) && p_start > pos {
                // A subsequent rolling cue already contains the unfinished
                // tail. Keep the earlier complete sentence separate.
                if n_start > p_start
                    && let Some((head, tail)) = split_first_sentence(&p_flat)
                    && n_flat
                        .get(..tail.len())
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(&tail))
                    && n_flat[tail.len()..].starts_with(char::is_whitespace)
                {
                    prev.text = head;
                    prev.end_us = Some(p_end.min(n_start));
                    out.push(next);
                    continue;
                }
                if let Some((head, tail)) = split_first_sentence(&delta) {
                    let combined = format!("{p_flat} {head}");
                    if combined.len() <= 150 && n_end.saturating_sub(p_start) <= 7_000_000 {
                        prev.text = combined;
                        if n_start > p_start {
                            prev.end_us = Some(p_end.min(n_start));
                        }
                        next.text = tail;
                        out.push(next);
                        continue;
                    }
                } else {
                    let combined = format!("{p_flat} {delta}");
                    if combined.len() <= 130 && n_end.saturating_sub(p_start) <= 6_000_000 {
                        prev.text = combined;
                        prev.end_us = Some(p_end.max(n_end));
                        continue;
                    }
                }
            } else if ends_sentence(&p_flat) {
                if n_start > p_start {
                    prev.end_us = Some(p_end.min(n_start));
                }
                next.text = delta;
                out.push(next);
                continue;
            }
            if n_start > p_start {
                prev.end_us = Some(p_end.min(n_start));
            }
        }
        out.push(next);
    }
    drop(incoming);
    *cues = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE: &str = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\na.vtt\n";
    const BOTH: &str = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\na.vtt\n#EXTINF:2,\nb.vtt\n";
    const CUE: &str = "WEBVTT\n\n00:00.100 --> 00:04.000\nHello.";
    const MANIFEST: &str = "https://example.org/one.m3u8";
    const A: &str = "https://example.org/a.vtt";
    const B: &str = "https://example.org/b.vtt";

    fn timeline(track: u64) -> impl FnMut(u64, &[(u64, &str)]) -> Value {
        let src = json!({"revision":1, "epoch":0, "anchor_us":0, "anchor_ticks":0, "tracks":[
            {"name":"One","language":"en","url":MANIFEST,"forced":false},
            {"name":"Two","language":"zh","url":"https://example.org/two.m3u8","forced":false}
        ]});
        let binding = Binding {
            attempt: 1,
            session: 1,
            source_revision: 1,
            epoch: 0,
            track,
            generation: 1,
        };
        let mut reader = Reader::new(&src.to_string(), binding).unwrap();
        let mut translation = super::super::translation::Overlay::default();
        move |now_ms, replies| {
            let p = Poll {
                now_ms,
                position_us: now_ms as i64 * 1000,
                completed: replies
                    .iter()
                    .map(|&(id, body)| Completion {
                        id,
                        body: body.to_owned(),
                    })
                    .collect(),
            };
            reader.poll(p, &mut translation).unwrap()
        }
    }

    #[test]
    fn permanent_live_loss_does_not_block_new_segments_or_playlist_refresh() {
        let mut poll = timeline(0);
        assert_eq!(poll(0, &[])["caption_fetch"][0]["url"], MANIFEST);
        assert_eq!(poll(1, &[(1, BOTH)])["caption_fetch"][0]["url"], A);
        assert_eq!(poll(100, &[(2, "")])["caption_fetch"][0]["url"], B);
        assert_eq!(poll(110, &[(3, CUE)])["rows"][0]["body"], "Hello.");
        assert_eq!(poll(600, &[])["caption_fetch"][0]["url"], A);
        assert_eq!(poll(610, &[(4, "")])["rows"][0]["body"], "Hello.");
        for n in 0..13 {
            let ms = 3000 * (n + 1);
            assert_eq!(poll(ms, &[])["caption_fetch"][0]["url"], MANIFEST);
            assert_eq!(poll(ms + 1, &[(5 + n, BOTH)])["caption_fetch"], json!([]));
        }
    }

    #[test]
    fn live_retry_only_accepts_its_own_response_and_expires_on_the_media_clock() {
        let mut poll = timeline(0);
        poll(0, &[]);
        poll(1, &[(1, LIVE)]);
        poll(5, &[(2, "")]);
        assert_eq!(poll(504, &[])["caption_fetch"], json!([]));
        assert_eq!(poll(505, &[])["caption_fetch"][0]["url"], A);
        assert_eq!(poll(510, &[(2, CUE)])["rows"], json!([]));
        assert_eq!(poll(520, &[(3, CUE)])["rows"][0]["body"], "Hello.");
        assert_eq!(poll(4000, &[])["rows"], json!([]));
    }

    #[test]
    fn live_refresh_keeps_the_retry_budget_and_drops_expired_requests() {
        for next in [
            BOTH,
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:1\n#EXTINF:2,\nb.vtt\n",
        ] {
            let mut poll = timeline(0);
            poll(0, &[]);
            poll(1, &[(1, LIVE)]);
            assert_eq!(poll(1002, &[(2, "")])["caption_fetch"][0]["url"], MANIFEST);
            assert_eq!(poll(1003, &[(3, next)])["caption_fetch"][0]["url"], B);
            let after = poll(1600, &[(4, "WEBVTT\n\n")]);
            if next == BOTH {
                assert_eq!(after["caption_fetch"][0]["url"], A);
                poll(1610, &[(5, "")]);
                assert_eq!(poll(2003, &[])["caption_fetch"][0]["url"], MANIFEST);
                assert_eq!(poll(2004, &[(6, BOTH)])["caption_fetch"], json!([]));
            } else {
                assert_eq!(after["caption_fetch"], json!([]));
            }
        }
    }

    #[test]
    fn failed_manifest_does_not_back_off_the_previous_window() {
        let mut poll = timeline(0);
        poll(0, &[]);
        poll(1, &[(1, BOTH)]);
        assert_eq!(poll(1002, &[(2, "")])["caption_fetch"][0]["url"], MANIFEST);
        assert_eq!(poll(1010, &[(3, "")])["caption_fetch"][0]["url"], B);
        assert_eq!(poll(1020, &[(4, CUE)])["rows"][0]["body"], "Hello.");
        assert_eq!(poll(1502, &[])["caption_fetch"][0]["url"], A);
        assert_eq!(poll(1510, &[(5, "")])["caption_fetch"], json!([]));
        assert_eq!(poll(3510, &[])["caption_fetch"][0]["url"], MANIFEST);
    }

    #[test]
    fn vod_retries_in_order_then_advances_and_respects_endlist() {
        let mut poll = timeline(0);
        poll(0, &[]);
        let vod = format!("{BOTH}#EXT-X-ENDLIST\n");
        assert_eq!(poll(1, &[(1, &vod)])["caption_fetch"][0]["url"], A);
        poll(100, &[(2, "")]);
        assert_eq!(poll(2599, &[])["caption_fetch"], json!([]));
        assert_eq!(poll(2600, &[])["caption_fetch"][0]["url"], A);
        poll(2700, &[(3, "")]);
        assert_eq!(poll(5200, &[])["caption_fetch"][0]["url"], A);
        assert_eq!(poll(5300, &[(4, "")])["caption_fetch"][0]["url"], B);
        assert_eq!(poll(5310, &[(5, "WEBVTT\n\n")])["caption_fetch"], json!([]));
        assert_eq!(poll(20000, &[])["caption_fetch"], json!([]));
    }

    #[test]
    fn secondary_lane_retry_never_hides_primary_or_retries_valid_empty_vtt() {
        let mut poll = timeline(2);
        poll(0, &[]);
        poll(1, &[(1, LIVE), (2, LIVE)]);
        let first = poll(100, &[(3, CUE), (4, "")]);
        assert_eq!(first["rows"][0]["body"], "Hello.");
        assert_eq!(first["caption_fetch"], json!([]));
        let retry = poll(600, &[]);
        assert_eq!(retry["caption_fetch"].as_array().unwrap().len(), 1);
        assert_eq!(poll(610, &[(5, "WEBVTT\n\n")])["rows"], first["rows"]);
        assert_eq!(
            poll(1001, &[])["caption_fetch"].as_array().unwrap().len(),
            2
        );
        assert_eq!(
            poll(1002, &[(6, LIVE), (7, LIVE)])["caption_fetch"],
            json!([])
        );
    }

    #[test]
    fn rolling_broadcast_cues_coalesce_into_complete_sentences() {
        let mk = |start_ms: i64, end_ms: i64, text: &str| Track {
            text: text.to_owned(),
            language: "en".to_owned(),
            start_us: Some(start_ms * 1000),
            end_us: Some(end_ms * 1000),
            speaker: None,
        };
        let mut cues = vec![
            mk(1000, 2200, "disappointing at only 33%, less\nthan"),
            mk(2000, 3200, "disappointing at only 33%, less\nthan half the"),
            mk(3000, 4200, "than half the 69% of the\nparliamentary"),
            mk(4000, 5200, "parliamentary election in\nOctober."),
            mk(
                5000,
                6200,
                "parliamentary election in\nOctober. So what happens now?",
            ),
        ];
        coalesce_rolling_cues(&mut cues, 0);
        assert_eq!(cues.len(), 2);
        assert_eq!(
            cues[0].text,
            "disappointing at only 33%, less than half the 69% of the parliamentary election in October."
        );
        assert_eq!(cues[1].text, "So what happens now?");
        assert!(cues[0].end_us.unwrap() <= cues[1].start_us.unwrap());
    }

    #[test]
    fn rolling_cues_preserve_the_previous_sentence_and_speaker_switch() {
        let raw = "WEBVTT\n\n00:01.000 --> 00:02.500\n<v Host>He resigned. The board voted</v>\n\n00:02.000 --> 00:04.000\n<v Host>The board voted to restore him.</v>\n\n00:04.000 --> 00:05.000\n<v Guest>The board voted to restore him.</v>";
        let mut cues = parse_vtt(
            raw,
            WebVtt {
                anchor_us: 0,
                anchor_ticks: 0,
                map: None,
            },
            "en",
        );
        coalesce_rolling_cues(&mut cues, 0);
        assert_eq!(
            cues.iter().map(|cue| cue.text.as_str()).collect::<Vec<_>>(),
            [
                "He resigned.",
                "The board voted to restore him.",
                "The board voted to restore him."
            ]
        );
        assert_eq!(cues[0].end_us, cues[1].start_us);
        assert_ne!(cues[1].speaker, cues[2].speaker);
    }

    #[test]
    fn rolling_cues_remove_only_a_confirmed_overlapping_fragment() {
        let raw = "WEBVTT\n\n00:01.000 --> 00:01.500\nA\n\n00:01.400 --> 00:03.000\nA reminder.\n\n00:03.200 --> 00:03.600\nNo.\n\n00:03.600 --> 00:05.000\nNo further news.";
        let mut cues = parse_vtt(
            raw,
            WebVtt {
                anchor_us: 0,
                anchor_ticks: 0,
                map: None,
            },
            "en",
        );
        coalesce_rolling_cues(&mut cues, 0);
        assert_eq!(
            cues.iter().map(|cue| cue.text.as_str()).collect::<Vec<_>>(),
            ["A reminder.", "No.", "No further news."]
        );
        assert_eq!(cues[0].start_us, Some(1_400_000));
    }

    #[test]
    fn encrypted_subtitle_playlist_marks_track_unusable_immediately() {
        let mut poll = timeline(0);
        poll(0, &[]);
        let encrypted = "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXTINF:5,\na.vtt\n";
        let out = poll(1, &[(1, encrypted)]);
        assert_eq!(out["caption_track_unusable"], json!(true));
        assert_eq!(out["caption_track_reason"], json!("encrypted_playlist"));
    }

    #[test]
    fn repeated_playlist_fetch_failure_marks_track_unusable() {
        let mut poll = timeline(0);
        assert_eq!(poll(0, &[])["caption_fetch"][0]["url"], MANIFEST);
        let first = poll(1, &[(1, "")]);
        assert!(first.get("caption_track_unusable").is_none());
        let retry = poll(2501, &[]);
        assert_eq!(retry["caption_fetch"][0]["url"], MANIFEST);
        let second = poll(2502, &[(2, "")]);
        assert_eq!(second["caption_track_unusable"], json!(true));
        assert_eq!(
            second["caption_track_reason"],
            json!("playlist_fetch_failed")
        );
    }
}
