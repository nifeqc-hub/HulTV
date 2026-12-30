use super::{
    Command, Engine, FailedLines, Playback, RouteUpdate, default_engine, identity, other_engine,
    recent, routes,
};
use crate::catalog::Line;
use std::sync::Arc;

impl Playback {
    pub(crate) fn load_route_samples(&mut self, samples: recent::RouteSamples) {
        self.route_samples = samples;
    }

    pub(crate) fn take_route_update(&mut self) -> Option<RouteUpdate> {
        self.pending_route_update.take()
    }

    pub(crate) fn failed_lines(&self) -> FailedLines {
        FailedLines(
            self.line_stats
                .iter()
                .filter_map(|(&id, quality)| quality.failed.then_some(id))
                .collect(),
        )
    }

    pub fn load_pinned_sources(&mut self, pinned: std::collections::HashMap<String, u32>) {
        self.pinned_sources = pinned;
    }

    pub fn pinned_source(&self, anchors: &[String]) -> Option<u32> {
        anchors
            .iter()
            .find_map(|anchor| self.pinned_sources.get(anchor).copied())
    }

    pub fn set_pinned_source(&mut self, anchors: &[String], slot: Option<u32>) {
        for anchor in anchors {
            self.pinned_sources.remove(anchor);
        }
        if let (Some(slot), Some(anchor)) = (slot, anchors.first()) {
            self.pinned_sources.insert(anchor.clone(), slot);
        }
    }

    pub fn prune_pinned_slot(&mut self, slot: u32) {
        self.pinned_sources.retain(|_, pinned| *pinned != slot);
    }

    pub fn load_pinned_engines(&mut self, pinned: std::collections::HashMap<String, Engine>) {
        self.pinned_engines = pinned;
    }

    pub fn pinned_engine(&self, anchors: &[String]) -> Option<Engine> {
        anchors
            .iter()
            .find_map(|anchor| self.pinned_engines.get(anchor).copied())
    }

    pub fn set_pinned_engine(&mut self, anchors: &[String], engine: Option<Engine>) {
        if anchors
            .iter()
            .any(|anchor| self.current_anchors.contains(anchor))
        {
            let was_manual = self.pinned_engine(anchors) == Some(Engine::System);
            if let Some(attempt) = &mut self.active {
                if engine.is_some() {
                    attempt.retry_with_automatic_engine = false;
                } else if was_manual && attempt.engine == Engine::System {
                    attempt.retry_with_automatic_engine = true;
                }
            }
        }
        for anchor in anchors {
            self.pinned_engines.remove(anchor);
        }
        if let (Some(engine), Some(anchor)) = (engine, anchors.first()) {
            self.pinned_engines.insert(anchor.clone(), engine);
        }
    }

    pub fn current_anchors(&self) -> Vec<String> {
        self.current_anchors.clone()
    }

    pub fn source_details(&self, channel: &crate::catalog::Selection<'_>) -> serde_json::Value {
        let mut lines = channel.lines.to_vec();
        self.rank(&mut lines);
        lines.sort_by_cached_key(|line| {
            let samples =
                [Engine::TvEngine, Engine::System].map(|engine| self.recent_route(line, engine));
            let latest_success = samples
                .iter()
                .flatten()
                .filter(|sample| sample.startup_ms.is_some())
                .map(|sample| sample.observed_at)
                .max();
            let failed = samples
                .iter()
                .all(|sample| sample.is_some_and(|sample| sample.startup_ms.is_none()));
            (failed, std::cmp::Reverse(latest_success))
        });
        let pinned = self
            .pinned_source(&channel.anchors)
            .filter(|slot| lines.iter().any(|l| l.source_slot == *slot));
        let mut seen = std::collections::HashSet::new();
        let mut ordered = Vec::new();
        for line in &lines {
            if seen.insert(line.source_slot) {
                ordered.push(line);
            }
        }
        let best_slot = ordered
            .iter()
            .find(|line| {
                self.line_stats
                    .get(&identity(line))
                    .is_none_or(|q| !q.failed)
            })
            .map(|l| l.source_slot);
        let slots: Vec<u32> = ordered.iter().map(|l| l.source_slot).collect();
        let items: Vec<serde_json::Value> = ordered
            .iter()
            .map(|line| {
                let q = self.line_stats.get(&identity(line)).copied().unwrap_or_default();
                let status = if q.failed {
                    "failed"
                } else if q.stable {
                    "stable"
                } else if q.startup_ms.is_some() {
                    "ready"
                } else {
                    "unknown"
                };
                serde_json::json!({
                    "slot": line.source_slot,
                    "status": status,
                    "startup_ms": q.startup_ms,
                    "recommended": ordered.len() > 1 && best_slot == Some(line.source_slot) && (q.stable || q.startup_ms.is_some()),
                })
            })
            .collect();
        serde_json::json!({
            "channel_sources": slots,
            "channel_source_details": {
                "pinned_slot": pinned,
                "pinned_engine": self.pinned_engine(&channel.anchors),
                "items": items,
            }
        })
    }

    pub fn select_channel(
        &mut self,
        channel: crate::catalog::Selection<'_>,
        source: Option<u32>,
        now: u64,
    ) -> Result<Option<Command>, &'static str> {
        self.select_preferred(channel, source, None, now)
    }

    pub fn select_with_engine(
        &mut self,
        channel: crate::catalog::Selection<'_>,
        source: Option<u32>,
        engine: Engine,
        now: u64,
    ) -> Result<Option<Command>, &'static str> {
        self.select_preferred(channel, source, Some(engine), now)
    }

    pub(super) fn recent_route(&self, line: &Line, engine: Engine) -> Option<recent::RouteSample> {
        let now = recent::wall_millis();
        let lookup = |key| {
            let sample = *self.route_samples.get(&key)?;
            let age = now.checked_sub(sample.observed_at)?;
            let limit = if sample.startup_ms.is_some() {
                recent::MAX_AGE
            } else {
                15 * 60 * 1000
            };
            (age <= limit).then_some(sample)
        };
        let player = recent::key(line, engine).and_then(lookup);
        let source = recent::source_key(line).and_then(lookup);
        match (player, source) {
            (Some(player), Some(source)) if source.observed_at > player.observed_at => Some(source),
            (player, source) => player.or(source),
        }
    }

    pub(super) fn recently_failed(&self, line: &Line, engine: Engine) -> bool {
        self.recent_route(line, engine)
            .is_some_and(|sample| sample.startup_ms.is_none())
    }

    pub(super) fn remember_route(&mut self, key: [u8; 32], success: Option<(Engine, u32)>) {
        let Some(anchor) = self.current_anchors.first() else {
            return;
        };
        let startup_ms = success.map(|(_, ms)| ms);
        let successful_engine = success.map(|(engine, _)| engine);
        if let Some(engine) = successful_engine {
            self.last_engines.insert(anchor.clone(), engine);
        }
        let sample = recent::RouteSample {
            observed_at: recent::wall_millis(),
            startup_ms,
        };
        if self.route_samples.len() >= recent::LIMIT
            && !self.route_samples.contains_key(&key)
            && let Some(oldest) = self
                .route_samples
                .iter()
                .min_by_key(|(_, sample)| sample.observed_at)
                .map(|(&key, _)| key)
        {
            self.route_samples.remove(&oldest);
        }
        self.route_samples.insert(key, sample);
        self.pending_route_update = Some(RouteUpdate {
            anchor: anchor.clone(),
            successful_engine,
            key,
            sample,
        });
    }

    fn select_preferred(
        &mut self,
        channel: crate::catalog::Selection<'_>,
        source: Option<u32>,
        requested_engine: Option<Engine>,
        now: u64,
    ) -> Result<Option<Command>, &'static str> {
        // The global setting seeds a new channel. Only an explicit request
        // for this attempt can override a known working route and player.
        let engine = requested_engine
            .or_else(|| self.pinned_engine(channel.anchors))
            .or_else(|| {
                channel
                    .anchors
                    .iter()
                    .find_map(|a| self.last_engines.get(a).copied())
            })
            .or(self.default_engine)
            .unwrap_or_else(default_engine);
        let mut lines = channel.lines.to_vec();
        self.rank_with_samples(&mut lines, Some(engine));
        if let Some(source) = source {
            if !lines.iter().any(|line| line.source_slot == source) {
                return Err("channelUnavailable");
            }
            lines.retain(|line| line.source_slot == source);
        }
        let alternate = other_engine(engine);
        let try_both = requested_engine.is_none();
        let remembered = lines
            .iter()
            .filter(|line| !self.source_cooling(line, now))
            .flat_map(|line| {
                [engine, alternate]
                    .into_iter()
                    .map(move |candidate| (line, candidate))
            })
            .filter_map(|(line, candidate)| {
                let sample = self.recent_route(line, candidate)?;
                sample
                    .startup_ms
                    .map(|_| (line, candidate, sample.observed_at))
            })
            .max_by_key(|(_, candidate, observed_at)| (*observed_at, *candidate == engine));
        let pinned = (!channel.original)
            .then(|| self.pinned_source(&channel.anchors))
            .flatten();
        let (first, engine) = if let Some((line, candidate, _)) = remembered {
            (line, if try_both { candidate } else { engine })
        } else {
            if let Some(slot) = pinned {
                lines.sort_by_key(|line| line.source_slot != slot);
            }
            let usable = |line: &&Arc<Line>, candidate| {
                !self.source_cooling(line, now) && !self.recently_failed(line, candidate)
            };
            if let Some(line) = lines.iter().find(|line| usable(line, engine)) {
                (line, engine)
            } else if try_both && let Some(line) = lines.iter().find(|line| usable(line, alternate))
            {
                (line, alternate)
            } else {
                let retry = lines
                    .iter()
                    .find(|line| !self.source_cooling(line, now))
                    .or_else(|| lines.first())
                    .ok_or("channelUnavailable")?;
                (retry, engine)
            }
        };
        let mut session = routes::Session::new(&channel, first, engine);
        if self.active.is_some() {
            // Release re-resolves the channel. Keep the selected URL and
            // player together when a subscription has multiple entries.
            session.restart_current(first);
        }
        let command = self.begin(vec![first.clone()], engine, now);
        if !self.release_failed {
            self.session = Some(session);
            self.current_anchors = channel.anchors.to_vec();
            self.pending_history = channel.anchors.first().cloned();
        }
        Ok(command)
    }

    pub fn take_history(&mut self) -> Option<String> {
        self.pending_history.take()
    }

    pub fn rank(&self, lines: &mut [Arc<Line>]) {
        self.rank_with_samples(lines, None);
    }

    pub(super) fn rank_with_samples(&self, lines: &mut [Arc<Line>], engine: Option<Engine>) {
        if lines.len() <= 1 {
            return;
        }
        let history = engine.filter(|_| self.optimize && !self.route_samples.is_empty());
        if !self.line_stats.is_empty()
            || !self.route_samples.is_empty()
            || (self.optimize && !self.stable.is_empty())
        {
            lines.sort_by_cached_key(|line| {
                let key = identity(line);
                let q = self.line_stats.get(&key).copied().unwrap_or_default();
                let stable_pos = if self.optimize {
                    self.stable
                        .iter()
                        .position(|k| *k == key)
                        .unwrap_or(usize::MAX)
                } else {
                    usize::MAX
                };
                let is_stable = q.stable || stable_pos != usize::MAX;
                let sample = history.and_then(|engine| self.recent_route(line, engine));
                let failed =
                    q.failed || engine.is_some_and(|engine| self.recently_failed(line, engine));
                let effective_ms = q
                    .startup_ms
                    .or_else(|| sample.and_then(|s| s.startup_ms))
                    .unwrap_or(u32::MAX);
                (failed, q.fail_count, !is_stable, effective_ms, stable_pos)
            });
        }
    }
}
