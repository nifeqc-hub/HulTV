//! Timed captions own visibility. The provider only knows the text and ticket.
mod context;
mod joined;
mod semantic;
use super::{
    Frame, Slot, Stage, Text,
    source::{Rows, Snapshot, Track, language_code, prepared_line},
};
use crate::translation::{Job, Rejection, Reply};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;

#[derive(Clone, Copy, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Layout {
    Bilingual,
    #[default]
    TranslatedOnly,
}

fn default_max_in_flight() -> usize {
    1
}

#[derive(Deserialize)]
pub(super) struct Config {
    generation: u64,
    target: Option<String>,
    #[serde(default)]
    layout: Layout,
    #[serde(default)]
    fallback: bool,
    #[serde(default)]
    eager: bool,
    #[serde(default)]
    require_speech_translation: bool,
    #[serde(default)]
    joined_speech: bool,
    #[serde(default)]
    readonly_speech: bool,
    #[serde(default)]
    semantic_hold: bool,
    #[serde(default = "default_max_in_flight")]
    max_in_flight: usize,
}

#[derive(PartialEq)]
enum Identity {
    Cue(u64, u64, i64),
    Source(u64, Track),
}

const READ_US: i64 = 600_000;
// Match the native renderer's latest admission time. Use media time for
// timed cues so a pause never consumes the wait budget.
const MAX_WAIT_US: i64 = 800_000;
// Leave two 60 Hz frames between the main-thread admission and display.
pub(super) const MIN_WINDOW_US: i64 = READ_US + 34_000;
pub(super) const FRAME_BUDGET_US: i64 = 17_000;

#[derive(Default)]
struct Work {
    pending: Option<Job>,
    staged: Option<(u64, Text)>,
    offered: bool,
    joined: Option<joined::Pair>,
    paired: bool,
    context: Option<context::Context>,
    context_retry: bool,
    held_until_us: Option<i64>,
    hold_reason: Option<&'static str>,
}

impl Work {
    fn take_staged(&mut self, continues: bool) -> Option<(u64, Text)> {
        let (ticket, text) = self.staged.take()?;
        if continues {
            let fragment = super::text::without_forced_stop(&text.body);
            if fragment != text.body {
                return Text::prepare(fragment).map(|text| (ticket, text));
            }
        }
        Some((ticket, text))
    }

    fn receive(
        &mut self,
        reply: Reply,
    ) -> Result<(Option<Rejection>, Option<Rejection>), &'static str> {
        let job = self
            .pending
            .take_if(|p| p.matches(&reply))
            .ok_or("staleTranslation")?;
        let ticket = reply.ticket;
        let result = job.validate_for_display(reply).and_then(|(s, warning)| {
            Text::prepare(&s)
                .map(|t| (t, warning))
                .ok_or(Rejection::Layout)
        });
        match result {
            Ok((text, warning)) => {
                self.staged = Some((ticket, text));
                Ok((None, warning))
            }
            Err(reason) => {
                self.staged = None;
                Ok((Some(reason), None))
            }
        }
    }
}

fn normalize_track_source(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn track_language(track: &Track) -> &str {
    match language_code(&track.language).as_str() {
        "" => "und",
        "en" => "en",
        "zh" if matches!(track.language.as_str(), "chi" | "zho") => "zh",
        _ => &track.language,
    }
}

#[derive(Default)]
pub(super) struct Overlay {
    config: Option<Config>,
    ticket: u64,
    frame: Option<Identity>,
    work: Work,
    upcoming: Option<(Identity, Work)>,
    ahead: Vec<(Identity, Work)>,
    calibrated_through: Option<i64>,
    visible: Option<(u64, Text)>,
    last_track_visible: Option<(u64, Text, i64)>,
    // Last speech actually projected on a clock tick, never an unshown draft.
    last_speech_window: Option<(i64, i64)>,
    wait_until: Option<i64>,
    source_committed: bool,
    history: VecDeque<String>,
    first_preroll_onset: Option<i64>,
    preroll_signalled: bool,
    service_ms: VecDeque<u32>,
}

impl Overlay {
    fn recent_context(&self, current: &str) -> Vec<String> {
        self.history
            .iter()
            .filter(|line| line.as_str() != current)
            .cloned()
            .collect()
    }

    fn remember_source(&mut self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed.len() > 256 {
            return;
        }
        if self.history.back().is_some_and(|last| last == trimmed) {
            return;
        }
        if self.history.len() == 3 {
            self.history.pop_front();
        }
        self.history.push_back(trimmed.to_owned());
    }
    pub fn tag(&self, output: &mut Value) {
        if let Some(config) = &self.config
            && config.target.is_some()
        {
            output["translation_generation"] = json!(config.generation);
            output["translation_layout"] = json!(config.layout);
        }
    }

    pub fn enabled(&self) -> bool {
        self.config.as_ref().is_some_and(|c| c.target.is_some())
    }

    pub fn eager(&self) -> bool {
        self.config
            .as_ref()
            .is_some_and(|c| c.eager && c.target.is_some())
    }

    pub(super) fn can_present(&self, frame: &Frame) -> bool {
        let Some(config) = self.config.as_ref().filter(|config| config.eager) else {
            return true;
        };
        if frame.stage == Stage::Track || (frame.stage != Stage::Final && !config.require_speech_translation) {
            return true;
        }
        (!config.require_speech_translation
            && (config.fallback || matches!(config.layout, Layout::Bilingual)))
            || config
                .target
                .as_ref()
                .is_some_and(|target| crate::translation::same_language(&frame.language, target))
            || self.has_eager_translation(frame)
    }

    pub(super) fn startup_ready(&self, slots: &[Slot]) -> bool {
        if !self.eager() {
            return false;
        }
        for slot in slots.iter().filter(|slot| slot.latest.stage != Stage::Track) {
            let Some(frame) = slot.frame.as_deref() else {
                return false;
            };
            match self.startup_frame_state(frame) {
                super::startup::FrameState::Ready => return true,
                super::startup::FrameState::Rejected => continue,
                super::startup::FrameState::Pending => return false,
            }
        }
        false
    }

    pub(super) fn startup_frame_state(&self, frame: &Frame) -> super::startup::FrameState {
        if self.ready_startup_frame(frame) {
            return super::startup::FrameState::Ready;
        }
        let key = Identity::Cue(frame.id, frame.revision, frame.start_us);
        if self.ahead.iter().any(|(id, work)| {
            id == &key
                && work.offered
                && work.pending.is_none()
                && work.staged.is_none()
                && work.held_until_us.is_none()
                && work.joined.is_none()
        }) {
            return super::startup::FrameState::Rejected;
        }
        super::startup::FrameState::Pending
    }

    pub(super) fn ready_startup_frame(&self, frame: &Frame) -> bool {
        frame.stage == Stage::Final
            && self.config.as_ref().and_then(|config| config.target.as_deref()).is_some_and(|target| {
                crate::translation::same_language(&frame.language, target)
                    || self.has_eager_translation(frame)
            })
    }

    pub fn has_eager_translation(&self, frame: &Frame) -> bool {
        let key = Identity::Cue(frame.id, frame.revision, frame.start_us);
        (self.frame.as_ref() == Some(&key) && self.visible.is_some())
            || self
                .ahead
                .iter()
                .any(|(id, work)| id == &key && work.staged.is_some())
    }

    pub fn enqueue_final(&mut self, frame: &Frame) {
        if !self.eager() || frame.stage != Stage::Final {
            return;
        }
        let key = Identity::Cue(frame.id, frame.revision, frame.start_us);
        self.ahead
            .retain(|(id, _)| !matches!(id, Identity::Cue(cue_id, rev, _) if *cue_id == frame.id && *rev != frame.revision));
        if self.ahead.iter().any(|(id, _)| id == &key) || self.ahead.len() >= super::MAX_CUES {
            return;
        }
        self.prepare_next(key, &frame.language, &frame.text.body, frame.isolated);
        if let Some(job) = self.upcoming.take() {
            self.ahead.push(job);
        }
    }

    pub(super) fn next_hold_deadline(&self) -> Option<i64> {
        self.ahead.iter().filter_map(|(_, w)| w.held_until_us).min()
    }

    fn estimated_service_us(&self) -> i64 {
        if self.service_ms.is_empty() {
            return 1_000_000;
        }
        let mut costs: Vec<_> = self.service_ms.iter().copied().collect();
        costs.sort_unstable();
        let p90 = i64::from(costs[(9 * costs.len() - 1) / 10]) * 1_000;
        p90.clamp(500_000, 3_000_000)
    }

    fn slot_for<'a>(slots: &'a [Slot], id: &Identity) -> Option<(&'a Frame, u32)> {
        let Identity::Cue(cid, rev, onset) = *id else {
            return None;
        };
        slots.iter().find_map(|s| {
            let f = s.frame.as_deref()?;
            (f.id == cid && f.revision == rev && f.start_us == onset)
                .then_some((f, s.latest.pause_ms))
        })
    }

    fn resolve_held_pre_dispatch(&mut self, slots: &[Slot], now: Option<i64>, output: &mut Value) {
        let Some(cfg) = &self.config else { return };
        if !cfg.semantic_hold || self.ahead.len() < 2 {
            return;
        }
        let Some(target) = cfg.target.as_deref() else {
            return;
        };
        let generation = cfg.generation;
        for i in 1..self.ahead.len() {
            let left_held = self.ahead[i - 1].1.held_until_us.is_some()
                && !self.ahead[i - 1].1.offered
                && self.ahead[i - 1].1.pending.is_some();
            if !left_held {
                continue;
            }
            let right_fresh = !self.ahead[i].1.offered
                && self.ahead[i].1.pending.is_some()
                && self.ahead[i].1.joined.is_none();
            let reason = self.ahead[i - 1].1.hold_reason.take().unwrap_or("held");
            let first_deadline = self.ahead[i - 1].1.held_until_us.take();
            if !right_fresh || self.ahead[i - 1].1.joined.is_some() {
                continue;
            }
            let Some((a, pause_a)) = Self::slot_for(slots, &self.ahead[i - 1].0) else {
                continue;
            };
            let Some((b, pause_b)) = Self::slot_for(slots, &self.ahead[i].0) else {
                continue;
            };
            let Some(merged_text) = semantic::merge_held_pair(a, b, pause_a) else {
                output["semantic_decision"] = json!({
                    "action": "release_boundary",
                    "reason": reason,
                    "cue_id": a.id,
                    "next_id": b.id
                });
                continue;
            };
            let Some(t_merged) = self.ticket.checked_add(1) else {
                continue;
            };
            let Some(t_fb_a) = t_merged.checked_add(1) else {
                continue;
            };
            let Some(t_fb_b) = t_fb_a.checked_add(1) else {
                continue;
            };
            let Ok(req) = Job::new(generation, t_merged, &a.language, target, &merged_text) else {
                continue;
            };
            let Ok(fb_a) = Job::new(generation, t_fb_a, &a.language, target, &a.text.body) else {
                continue;
            };
            let Ok(fb_b) = Job::new(generation, t_fb_b, &b.language, target, &b.text.body) else {
                continue;
            };
            self.ticket = t_fb_b;
            let first_id = Identity::Cue(a.id, a.revision, a.start_us);
            self.ahead[i - 1].1.pending = None;
            self.ahead[i - 1].1.offered = true;
            self.ahead[i].1.pending = Some(req);
            self.ahead[i].1.joined = Some(joined::Pair::pre_merged(first_id, fb_a, fb_b));
            // Dispatch merged two-cue pairs immediately without a secondary hold so long
            // merged sentences never consume the remaining headroom before audio onset.
            let _ = (now, first_deadline, pause_b);
            output["semantic_decision"] = json!({
                "action": "merged",
                "reason": reason,
                "from_id": a.id,
                "to_id": b.id
            });
        }
    }

    pub fn offer_eager(&mut self, slots: &[Slot], now: Option<i64>, output: &mut Value) {
        if !self.eager() {
            return;
        }
        self.resolve_held_pre_dispatch(slots, now, output);
        let semantic_hold = self.config.as_ref().is_some_and(|c| c.semantic_hold);
        let limit = self
            .config
            .as_ref()
            .map_or(1, |c| c.max_in_flight.clamp(1, 3));
        let in_flight = self
            .ahead
            .iter()
            .filter(|(_, w)| w.offered && w.pending.is_some())
            .count();
        let est_service_us = self.estimated_service_us();
        let last_idx = self.ahead.len().checked_sub(1);
        let mut indices = Vec::with_capacity(limit);
        for (i, (id, w)) in self.ahead.iter_mut().enumerate() {
            if w.pending.is_none() {
                continue;
            }
            if semantic_hold
                && !w.offered
                && w.joined.is_some()
                && let Some(deadline) = w.held_until_us
            {
                if last_idx == Some(i)
                    && let Some(cur_now) = now
                    && cur_now < deadline
                    && deadline.saturating_sub(cur_now) >= 150_000
                {
                    continue;
                }
                let prev_reason = w.hold_reason.take().unwrap_or("held");
                w.held_until_us = None;
                output["semantic_decision"] = json!({
                    "action": "release_budget",
                    "reason": prev_reason
                });
            }
            if semantic_hold
                && !w.offered
                && w.joined.is_none()
                && last_idx == Some(i)
                && let Some(cur_now) = now
                && let Some((frame, pause_ms)) = Self::slot_for(slots, id)
            {
                match semantic::assess(frame, pause_ms) {
                    semantic::Verdict::Continue(reason) => {
                        let deadline = semantic::dispatch_deadline_us(
                            frame.start_us,
                            est_service_us,
                            in_flight,
                        );
                        if cur_now < deadline && deadline.saturating_sub(cur_now) >= 150_000 {
                            w.held_until_us = Some(deadline);
                            w.hold_reason = Some(reason);
                            output["semantic_decision"] = json!({
                                "action": "hold",
                                "reason": reason,
                                "cue_id": frame.id,
                                "deadline_us": deadline,
                                "headroom_us": frame.start_us.saturating_sub(cur_now)
                            });
                            continue;
                        }
                        if w.held_until_us.take().is_some() {
                            let prev_reason = w.hold_reason.take().unwrap_or(reason);
                            output["semantic_decision"] = json!({
                                "action": "release_budget",
                                "reason": prev_reason,
                                "cue_id": frame.id
                            });
                        }
                    }
                    semantic::Verdict::Complete => {
                        w.held_until_us = None;
                        w.hold_reason = None;
                    }
                }
            }
            indices.push(i);
            if indices.len() >= limit {
                break;
            }
        }
        if indices.is_empty() {
            return;
        }
        for &index in &indices {
            if !self.ahead[index].1.offered {
                if self.ahead[index].1.joined.is_none() {
                    self.try_join(index, slots, now);
                }
                self.select_context(index, slots, now);
                self.ahead[index].1.offered = true;
            }
        }
        let pending_count = self
            .ahead
            .iter()
            .filter(|(_, w)| w.pending.is_some())
            .count();
        let min_headroom_us = self.join_budget().unwrap_or(1_500_000) + 1_200_000;
        let joined_speech = self.config.as_ref().is_some_and(|cfg| cfg.joined_speech);
        let mut payloads = Vec::with_capacity(indices.len());
        for &index in &indices {
            let Some((key, work)) = self.ahead.get(index) else {
                continue;
            };
            if let (Identity::Cue(id, revision, onset), Some(job)) = (key, &work.pending) {
                let mut payload = job.payload();
                // Drop previous-sentence context during live playback when speech is fast
                // (queue backlog) or time headroom is tight, protecting translation speed.
                if joined_speech {
                    payload.as_object_mut().unwrap().remove("context");
                    work.context_payload(&mut payload);
                } else if now
                    .is_some_and(|t| pending_count > 1 || onset.saturating_sub(t) < min_headroom_us)
                {
                    if let Some(obj) = payload.as_object_mut() {
                        obj.remove("context");
                    }
                }
                payload["speech_onset_us"] = json!(onset);
                payload["cue_id"] = json!(id);
                payload["cue_revision"] = json!(revision);
                if let Some(joined) = &work.joined {
                    payload["joined_from_us"] = json!(joined.first_onset());
                }
                payloads.push(payload);
            }
        }
        if payloads.is_empty() {
            return;
        }
        output["translation_job"] = payloads[0].clone();
        if limit > 1 {
            output["translation_jobs"] = json!(payloads);
        }
        self.tag(output);
    }

    pub fn configure(&mut self, config: Config) -> Result<(), &'static str> {
        if config.generation == 0
            || self
                .config
                .as_ref()
                .is_some_and(|c| c.generation >= config.generation)
        {
            return Err("staleTranslation");
        }
        if config
            .target
            .as_ref()
            .is_some_and(|t| !crate::translation::valid_language(t))
        {
            return Err("invalidTranslation");
        }
        *self = Self {
            config: Some(config),
            ..Self::default()
        };
        Ok(())
    }

    pub fn layout(&mut self, generation: u64, layout: Layout) -> Result<(), &'static str> {
        let config = self
            .config
            .as_mut()
            .filter(|c| c.generation == generation)
            .ok_or("staleTranslation")?;
        config.layout = layout;
        Ok(())
    }

    pub fn receive(
        &mut self,
        reply: Reply,
        slots: &[Slot],
        now: Option<i64>,
        elapsed: Option<u32>,
    ) -> Result<(Option<Rejection>, Option<Rejection>, bool), &'static str> {
        let (identity, rejection, warning) = if let Some(i) = self
            .ahead
            .iter()
            .position(|(_, work)| work.pending.as_ref().is_some_and(|job| job.matches(&reply)))
        {
            let (status, warn) = if let Some(pair) = self.ahead[i].1.joined.take() {
                (self.finish_join(i, pair, reply, slots, now)?, None)
            } else {
                let (rejection, warn) = self.ahead[i].1.receive(reply)?;
                (self.check_context(i, slots, now, elapsed, rejection), warn)
            };
            (Some(&self.ahead[i].0), status, warn)
        } else if let Some((identity, work)) = self.upcoming.as_mut()
            && work.pending.as_ref().is_some_and(|job| job.matches(&reply))
        {
            let (rej, warn) = work.receive(reply)?;
            (Some(&*identity), rej, warn)
        } else {
            let (rej, warn) = self.work.receive(reply)?;
            if rej.is_some() {
                self.last_track_visible = None;
            }
            (self.frame.as_ref(), rej, warn)
        };
        let onset = match identity {
            Some(Identity::Cue(_, _, onset)) => Some(*onset),
            _ => None,
        };
        let mut ready = false;
        if rejection.is_none()
            && self.eager()
            && !self.preroll_signalled
            && let Some(onset) = onset
        {
            if let Some(first) = self.first_preroll_onset {
                ready = first != onset;
                self.preroll_signalled = ready;
            } else {
                self.first_preroll_onset = Some(onset);
            }
        }
        Ok((rejection, warning, ready))
    }

    // The selected WebVTT lane and timed final speech share one lookahead
    // slot. Never displace a job for the sentence currently on screen.
    pub fn anticipate(&mut self, next: Option<&Track>, output: &mut Value) {
        let Some(track) = next else {
            self.upcoming = None;
            return;
        };
        if !self.enabled() {
            return;
        }
        if !matches!(&self.upcoming, Some((Identity::Source(0, t), _)) if t == track) {
            self.upcoming = None;
            if output.get("translation_job").is_some() {
                return;
            }
            let probe = Snapshot {
                sequence: 0,
                callback: None,
                position_us: track.start_us,
                primary: Some(track.clone()),
                secondary: vec![],
            };
            if !matches!(probe.rows(true), Ok(Rows::Single(_))) {
                return;
            }
            let normalized = normalize_track_source(&track.text);
            self.prepare_next(
                Identity::Source(0, track.clone()),
                track_language(track),
                &normalized,
                false,
            );
        }
        self.offer_next(output);
    }

    pub fn prime(&mut self, slots: &[Slot], position: i64, calibrating: bool, output: &mut Value) {
        if self.eager() {
            return;
        }
        let horizon = if calibrating { 10_000_000 } else { 4_000_000 };
        if calibrating
            && let Some((Identity::Cue(_, _, onset), work)) = &self.upcoming
            && work.pending.is_none()
        {
            self.calibrated_through = Some(*onset);
            self.upcoming = None;
        }
        let next = slots
            .iter()
            .filter_map(|slot| slot.frame.as_deref())
            .find(|frame| {
                frame.stage == Stage::Final
                    && self
                        .calibrated_through
                        .is_none_or(|last| frame.start_us > last)
                    && frame.end_us > position
                    && frame.start_us.saturating_sub(position) <= horizon
            });
        self.anticipate_final(next, output);
    }

    fn anticipate_final(&mut self, next: Option<&Frame>, output: &mut Value) {
        let Some(frame) = next.filter(|f| f.stage == Stage::Final) else {
            self.upcoming = None;
            return;
        };
        let key = Identity::Cue(frame.id, frame.revision, frame.start_us);
        if !matches!(&self.upcoming, Some((id, _)) if id == &key) {
            self.upcoming = None;
            if output.get("translation_job").is_some() {
                return;
            }
            self.prepare_next(key, &frame.language, &frame.text.body, frame.isolated);
        }
        self.offer_next(output);
    }

    fn prepare_next(&mut self, key: Identity, source: &str, text: &str, isolated: bool) {
        let Some(config) = &self.config else { return };
        let Some(target) = &config.target else { return };
        // A provisional cue can be translated on its own. Do not carry a
        // preceding fragment across it into the next translation.
        if isolated {
            self.history.clear();
        }
        if source == "und" || crate::translation::same_language(source, target) {
            return;
        }
        let Some(ticket) = self.ticket.checked_add(1) else {
            return;
        };
        let Ok(job) = Job::new(config.generation, ticket, source, target, text) else {
            return;
        };
        let job = if isolated {
            job
        } else {
            let job = job.with_context(self.recent_context(text));
            self.remember_source(text);
            job
        };
        self.ticket = ticket;
        self.upcoming = Some((
            key,
            Work {
                pending: Some(job),
                ..Work::default()
            },
        ));
    }

    fn offer_next(&self, output: &mut Value) {
        if output.get("translation_job").is_none()
            && let Some((identity, work)) = &self.upcoming
            && let Some(job) = &work.pending
        {
            let mut payload = job.payload();
            if let Identity::Cue(_, _, onset) = identity {
                payload["speech_onset_us"] = json!(onset);
            }
            output["translation_job"] = payload;
        }
    }

    pub fn snapshot(&mut self, snapshot: &Snapshot, rows: Rows, paired: bool, output: &mut Value) {
        output["rows"] = match rows {
            Rows::Empty => json!([]),
            Rows::Single(line) => json!([line]),
            Rows::Pair([first, second], languages) => {
                self.reset_frame(None);
                output["rows"] = self.authored_pair(first, second, languages);
                return;
            }
        };
        if !self.enabled() {
            return;
        }
        let Some(track) = snapshot
            .primary
            .as_ref()
            .filter(|_| output["rows"][0].is_object())
        else {
            self.reset_frame(None);
            return;
        };
        if let Some(start) = track.start_us {
            output["caption_presentation_us"] = json!(start);
        }
        // Do not request a machine translation during a gap in an authored pair.
        if paired {
            self.reset_frame(None);
            if let Some(config) = &self.config
                && matches!(config.layout, Layout::TranslatedOnly)
                && !config.fallback
                && config.target.as_deref().map(language_code)
                    != Some(language_code(&track.language))
            {
                output["rows"] = json!([]);
            }
            return;
        }
        let language = track_language(track);
        // HLS identity follows the actual interval, never the HTTP request id.
        let callback = if track.start_us.is_some() && track.end_us.is_some() {
            0
        } else {
            snapshot.callback.unwrap_or(snapshot.sequence)
        };
        let key = Identity::Source(callback, track.clone());
        let remaining = track
            .end_us
            .zip(snapshot.position_us)
            .map(|(end, pos)| end.saturating_sub(pos));
        let normalized = normalize_track_source(&track.text);
        self.render(
            Some((key, language, &normalized, false, false)),
            remaining,
            snapshot.position_us,
            true,
            None,
            false,
            remaining.is_some(),
            output,
        );
    }

    fn authored_pair(&self, first: Value, second: Value, languages: [String; 2]) -> Value {
        let Some(config) = &self.config else {
            return json!([first, second]);
        };
        let Some(target) = config.target.as_deref().map(language_code) else {
            return json!([first, second]);
        };
        match (
            config.layout,
            languages
                .iter()
                .position(|lang| !lang.is_empty() && *lang == target),
        ) {
            (Layout::TranslatedOnly, Some(0)) => json!([first]),
            (Layout::TranslatedOnly, Some(_)) => json!([second]),
            (Layout::TranslatedOnly, None) if !config.fallback => json!([]),
            (Layout::TranslatedOnly, None) => json!([first]),
            (Layout::Bilingual, Some(0)) => json!([second, first]),
            (Layout::Bilingual, _) => json!([first, second]),
        }
    }

    fn reset_frame(&mut self, key: Option<Identity>) {
        self.frame = key;
        self.wait_until = None;
        self.source_committed = false;
        self.work = Work::default();
        self.visible = None;
    }

    pub fn project(
        &mut self,
        frame: Option<&Frame>,
        slots: &[Slot],
        remaining: i64,
        position: Option<i64>,
        fresh_clock: bool,
        output: &mut Value,
    ) -> bool {
        if !self.enabled() {
            return false;
        }
        let current = frame
            .filter(|f| matches!(f.stage, Stage::Track | Stage::Final | Stage::Stable))
            .map(|f| {
                (
                    Identity::Cue(f.id, f.revision, f.start_us),
                    f.language.as_str(),
                    f.text.body.as_str(),
                    f.isolated,
                    f.continues,
                )
            });
        let timed_start_by = frame
            .filter(|frame| frame.stage == Stage::Final)
            .and_then(|frame| slots.iter().find(|slot| slot.latest.id == frame.id))
            .and_then(|slot| slot.latest.start_by());
        let can_upgrade_fallback = self.eager() && frame.is_some_and(|f| f.stage == Stage::Final);
        let updated = self.render(
            current,
            Some(remaining),
            position,
            fresh_clock,
            timed_start_by,
            can_upgrade_fallback,
            frame.is_some_and(|f| f.stage == Stage::Track),
            output,
        );
        if fresh_clock {
            self.last_speech_window = frame
                .zip(position)
                .filter(|_| can_upgrade_fallback && output["rows"][0].is_object())
                .map(|(f, now)| (f.start_us, now.saturating_add(remaining)));
        }
        if self.eager() {
            self.ahead.retain(|(key, _)| {
                slots.iter().any(|slot| {
                    slot.frame.as_deref().is_some_and(|frame| {
                        key == &Identity::Cue(frame.id, frame.revision, frame.start_us)
                    })
                })
            });
            return updated;
        }
        let Some(now) = position.filter(|_| fresh_clock) else {
            return updated;
        };
        // Only final timed cues are eligible. Ordinary ASR updates still
        // wait for the speech gate. Offer on clock polls, never on a push
        // whose reply may be ignored or omit the current provider job.
        let next = slots
            .iter()
            .filter_map(|s| s.frame.as_deref())
            .find(|f| f.start_us > now && f.start_us - now <= 4_000_000);
        let previous = (self.ticket, self.upcoming.is_some());
        self.anticipate_final(next, output);
        // Hosts may suppress an unchanged view version, even when a
        // provider request has just become eligible or was withdrawn.
        updated || previous != (self.ticket, self.upcoming.is_some())
    }

    // A callback without an end PTS stays valid only until the next native
    // replacement or clear. Timed sources retain their original deadline.
    fn render(
        &mut self,
        current: Option<(Identity, &str, &str, bool, bool)>,
        remaining: Option<i64>,
        position: Option<i64>,
        fresh_clock: bool,
        timed_start_by: Option<i64>,
        can_upgrade_fallback: bool,
        is_track: bool,
        output: &mut Value,
    ) -> bool {
        let (key, source) = match current {
            Some((key, language, text, isolated, continues)) => {
                (Some(key), Some((language, text, isolated, continues)))
            }
            None => (None, None),
        };
        let continues = source.is_some_and(|(_, _, _, continues)| continues);
        if !is_track {
            self.last_track_visible = None;
        }
        let changed = key != self.frame;
        // A new final replacing visible speech already has usable source text.
        // Do not insert a blank wait between them. A gap still starts a fresh wait.
        let handoff = changed
            && can_upgrade_fallback
            && matches!(&key, Some(Identity::Cue(_, _, onset))
                if self.last_speech_window.is_some_and(|(start, end)| start < *onset && *onset <= end));
        // A ready translation can start at the first tick of a short cue.
        // A later start must still leave time to read the result.
        let min_window = if !changed && self.source_committed && can_upgrade_fallback {
            MIN_WINDOW_US
        } else if timed_start_by.is_none() {
            MIN_WINDOW_US
        } else if !changed
            && self
                .config
                .as_ref()
                .is_some_and(|c| c.fallback || matches!(c.layout, Layout::Bilingual))
        {
            super::MIN_DISPLAY_WINDOW_US
        } else {
            FRAME_BUDGET_US
        };
        let readable = remaining.is_none_or(|left| left >= min_window)
            && timed_start_by
                .zip(position)
                .is_none_or(|(deadline, now)| now <= deadline);
        let mut updated = false;
        let mut promoted = false;
        if changed {
            self.reset_frame(key);
            if let Some(active) = &self.frame
                && let Some((_, work)) = self.upcoming.take_if(|(id, _)| id == active)
            {
                self.work = work;
                promoted = true;
            }
        }
        if self.source_committed && !can_upgrade_fallback {
            if self
                .config
                .as_ref()
                .is_some_and(|c| matches!(c.layout, Layout::Bilingual))
            {
                output["reserved_rows"] = json!(2);
            }
            return false;
        }
        if self.eager()
            && fresh_clock
            && self.visible.is_none()
            && readable
            && let Some((_, work)) = self
                .ahead
                .iter_mut()
                .find(|(id, _)| Some(id) == self.frame.as_ref())
        {
            self.visible = work.take_staged(continues);
            updated |= self.visible.is_some();
        }
        let Some(config) = &self.config else {
            return false;
        };
        let Some(target) = &config.target else {
            return false;
        };
        let mut remember: Option<String> = None;
        if let Some((language, text, isolated, _)) = source {
            // Eager and promoted jobs already handled their boundary at
            // creation. Reapplying it here would erase newer lookahead.
            if isolated && changed && !config.eager && !promoted {
                self.history.clear();
            }
            if crate::translation::same_language(language, target) {
                return false;
            }
            if changed
                && !config.eager
                && !promoted
                && readable
                && language != "und"
                && let Some(ticket) = self.ticket.checked_add(1)
                && let Ok(job) = Job::new(config.generation, ticket, language, target, text)
            {
                let job = if isolated {
                    job
                } else {
                    remember = Some(text.to_owned());
                    job.with_context(self.recent_context(text))
                };
                self.ticket = ticket;
                self.work.pending = Some(job);
            }
            // A speech push may precede a visible clock tick, and a host may
            // discard a stale poll. Present the same ticket until acknowledged.
            if readable
                && (changed || fresh_clock)
                && let Some(job) = &self.work.pending
            {
                let mut payload = job.payload();
                if let Some(Identity::Cue(_, _, onset)) = &self.frame {
                    payload["speech_onset_us"] = json!(onset);
                }
                output["translation_job"] = payload;
            }
            if fresh_clock && let Some(text) = self.work.take_staged(continues) {
                if readable {
                    self.visible = Some(text);
                }
                updated = true;
            }
        }
        // Only wait for this cue. A lookahead job may belong to a different
        // sentence, and a staged reply still needs a fresh playback clock.
        let replace = matches!(config.layout, Layout::TranslatedOnly);
        let waiting = !self.source_committed
            && self.visible.is_none()
            && (config.fallback || !replace)
            && (self.work.pending.is_some()
                || self.work.staged.is_some()
                || self.ahead.iter().any(|(key, work)| {
                    Some(key) == self.frame.as_ref()
                        && (work.pending.is_some() || work.staged.is_some())
                }));
        let mut hold = false;
        if waiting {
            // Native captions and OCR have no end PTS or polling clock.
            // Ask the host to resolve the pending job at the same deadline.
            if remaining.is_none() && output["translation_job"].is_object() {
                output["translation_job"]["display_budget_ms"] = json!(MAX_WAIT_US / 1000);
            }
            hold = readable && !handoff;
            if let Some((now, left)) = position.zip(remaining) {
                let reserve = if timed_start_by.is_some() || replace {
                    super::MIN_DISPLAY_WINDOW_US
                } else {
                    MIN_WINDOW_US
                };
                let latest = now
                    .saturating_add(left)
                    .saturating_sub(reserve)
                    .min(timed_start_by.unwrap_or(i64::MAX))
                    .saturating_sub(super::RENDER_TICK_US);
                let deadline = self
                    .wait_until
                    .get_or_insert_with(|| now.saturating_add(MAX_WAIT_US));
                *deadline = (*deadline).min(latest);
                hold &= now < *deadline;
                if hold {
                    if let Some(delay) = output["caption_wait"].as_i64() {
                        output["caption_wait"] = json!(delay.min((*deadline - now + 999) / 1000));
                    } else if let Some(next) = output["next_us"].as_i64() {
                        output["next_us"] = json!(next.min(*deadline));
                    }
                }
            }
            if !hold {
                // Keep the original visible while waiting for an eligible final reply.
                self.source_committed = true;
                self.last_track_visible = None;
                updated = true;
            }
        }
        let rows = output["rows"].as_array_mut().unwrap();
        if rows.is_empty() {
            return updated;
        }
        let fresh_track_carry = is_track
            && replace
            && self.visible.is_none()
            && self.work.pending.is_some()
            && self
                .last_track_visible
                .as_ref()
                .is_some_and(|(_, _, shown_at)| {
                    position.is_none_or(|now| {
                        now >= *shown_at && now.saturating_sub(*shown_at) <= 1_500_000
                    })
                });
        let suppress_short_track = is_track
            && replace
            && self.visible.is_none()
            && !readable
            && (changed || fresh_track_carry);
        let original =
            (replace && config.fallback && self.visible.is_some()).then(|| rows[0].clone());
        if hold || suppress_short_track || (replace && (self.visible.is_some() || !config.fallback))
        {
            rows.clear();
        }
        if let Some((id, text)) = &self.visible {
            if is_track && replace {
                self.last_track_visible = Some((*id, text.clone(), position.unwrap_or(0)));
            }
            rows.push(prepared_line(text));
            if let Some(original) = original {
                output["translation_original"] = original;
            }
            if let Some((pos, left)) = position.zip(remaining) {
                output["translation_id"] = json!(id);
                let end_limit = pos.saturating_add(left).saturating_sub(min_window);
                let limit =
                    timed_start_by.map_or(end_limit, |start_limit| start_limit.min(end_limit));
                output["translation_start_by"] = json!(limit);
            } else if config.fallback && matches!(self.frame, Some(Identity::Source(..))) {
                output["translation_native_id"] = json!(id);
            }
        } else if (hold || suppress_short_track)
            && fresh_track_carry
            && let Some((id, text, _)) = &self.last_track_visible
        {
            rows.push(prepared_line(text));
            if position.is_some() {
                output["translation_id"] = json!(id);
            }
        }
        if matches!(config.layout, Layout::Bilingual) {
            output["reserved_rows"] = json!(2);
        }
        if let Some(text) = remember {
            self.remember_source(&text);
        }
        updated
    }
}
