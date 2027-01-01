mod feedback;
mod recent;
mod routes;
mod selection;
#[cfg(test)]
mod tests;

use crate::catalog::Line;
pub(crate) use recent::RouteUpdate;
use serde::Serialize;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Event {
    Refreshed,
    Preview,
    Suspended,
    Resumed,
    Output,
    Recovering,
    DelayedStartup,
    CaptionStartup,
    SourceStarted,
    RestartForCaptionDelay,
    Failure,
    SourceFailure,
    Released,
    Tick,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Engine {
    #[default]
    System,
    TvEngine,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ReleaseReason {
    SelectionChanged,
    ManualEngine,
    Stopped,
    Completed,
    CaptionDelay,
    MediaFailure,
    NoOutput,
    SourceRevoked,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Command {
    Start {
        continuing: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        recovery: Option<&'static str>,
        engine: Engine,
        attempt: u64,
        address: String,
        credential_ref: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        agent_ref: Option<String>,
        source: String,
        source_slot: u32,
    },
    Release {
        attempt: u64,
        reason: ReleaseReason,
    },
    Refresh {
        attempt: u64,
        slots: Vec<u32>,
        timeout_ms: u64,
    },
    Playing {
        attempt: u64,
    },
    End {
        reason: &'static str,
        #[serde(flatten)]
        report: Option<feedback::Report>,
    },
}

#[derive(Clone, Copy, Default, Debug)]
struct LineQuality {
    stable: bool,
    startup_ms: Option<u32>,
    failed: bool,
    fail_count: u8,
    // Monotonic, process-local. A new URL has a different identity.
    source_retry_after: u64,
}

#[derive(Default)]
pub struct Playback {
    next_attempt: u64,
    feedback: feedback::Feedback,
    selection_started: bool,
    // Bounded, session-local observations. No URLs or credentials in preferences.
    stable: std::collections::VecDeque<u64>,
    line_stats: std::collections::HashMap<u64, LineQuality>,
    line_stats_order: std::collections::VecDeque<u64>,
    route_samples: recent::RouteSamples,
    pending_route_update: Option<RouteUpdate>,
    pinned_sources: std::collections::HashMap<String, u32>,
    pinned_engines: std::collections::HashMap<String, Engine>,
    pub(super) last_engines: std::collections::HashMap<String, Engine>,
    pub default_engine: Option<Engine>,
    current_anchors: Vec<String>,
    pub optimize: bool,
    remaining: Vec<Arc<Line>>,
    next_engine: Engine,
    next_stall_reconnected: bool,
    next_fallback_used: bool,
    active: Option<Attempt>,
    release_failed: bool,
    pending_end: Option<&'static str>,
    pending_history: Option<String>,
    session: Option<routes::Session>,
    cooldown: std::collections::HashMap<u32, u64>,
}

fn default_engine() -> Engine {
    Engine::TvEngine
}

fn other_engine(engine: Engine) -> Engine {
    match engine {
        Engine::System => Engine::TvEngine,
        Engine::TvEngine => Engine::System,
    }
}

fn system_fallback_allowed() -> bool {
    #[cfg(all(target_os = "android", feature = "verify-tve-only"))]
    {
        false
    }
    #[cfg(not(all(target_os = "android", feature = "verify-tve-only")))]
    {
        #[cfg(all(debug_assertions, target_os = "tvos"))]
        if std::env::var_os("HULTV_VERIFY_TVE_ONLY").is_some_and(|value| value == "1") {
            return false;
        }
        true
    }
}

fn identity(line: &Line) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (
        line.source_slot,
        &line.address,
        &line.credential_ref,
        &line.agent_ref,
    )
        .hash(&mut hash);
    hash.finish()
}

struct Attempt {
    line: Arc<Line>,
    engine: Engine,
    identity: u64,
    suspended: bool,
    first_output: Option<u64>,
    measure_startup: bool,
    delayed_start: bool,
    caption_start: bool,
    source_started: bool,
    retry_with_automatic_engine: bool,
    stall_reconnected: bool,
    fallback_used: bool,
    id: u64,
    state: State,
}

enum State {
    Starting { since: u64 },
    Playing { last_output: u64 },
    Recovering { since: u64 },
    Releasing { since: u64 },
}

#[derive(Default)]
pub(crate) struct FailedLines(std::collections::HashSet<u64>);

impl FailedLines {
    pub(crate) fn contains(&self, line: &Line) -> bool {
        self.0.contains(&identity(line))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Playback {
    pub(super) fn accepts_output(&self, id: u64) -> bool {
        self.active
            .as_ref()
            .is_some_and(|a| a.id == id && !matches!(a.state, State::Releasing { .. }))
    }

    pub fn is_idle(&self) -> bool {
        self.active.is_none() && self.remaining.is_empty() && !self.refreshing()
    }

    #[cfg(test)]
    pub fn select(&mut self, lines: Vec<Arc<Line>>, now: u64) -> Option<Command> {
        self.begin(lines, Engine::System, now)
    }

    fn begin(&mut self, lines: Vec<Arc<Line>>, engine: Engine, now: u64) -> Option<Command> {
        if self.release_failed {
            return Some(self.feedback.end("releaseFailed"));
        }
        self.feedback = feedback::Feedback::default();
        self.selection_started = false;
        self.next_engine = engine;
        self.next_fallback_used = false;
        self.next_stall_reconnected = false;
        self.pending_end = None;
        self.remaining = lines.into_iter().rev().collect();
        if self.active.is_some() {
            self.release(now, ReleaseReason::SelectionChanged)
        } else {
            Some(self.start(now))
        }
    }

    fn source_cooling(&self, line: &Line, now: u64) -> bool {
        self.line_stats
            .get(&identity(line))
            .is_some_and(|q| now < q.source_retry_after)
    }

    fn line_stat_mut(&mut self, key: u64) -> &mut LineQuality {
        if !self.line_stats.contains_key(&key) {
            while self.line_stats.len() >= 512 {
                if let Some(oldest) = self.line_stats_order.pop_front() {
                    self.line_stats.remove(&oldest);
                } else {
                    break;
                }
            }
            self.line_stats_order.push_back(key);
        }
        self.line_stats.entry(key).or_default()
    }

    pub fn switch_engine(&mut self, engine: Engine, now: u64) -> Option<Command> {
        let line = {
            let current = self.active.as_ref()?;
            if current.engine == engine
                || !matches!(
                    current.state,
                    State::Playing { .. } | State::Recovering { .. }
                )
            {
                return None;
            }
            current.line.clone()
        };
        if let Some(session) = &mut self.session {
            session.restart_current(&line);
            session.preferred_engine = engine;
        } else {
            self.remaining.push(line);
        }
        // An explicit player change ends the current caption choice. An
        // automatic system fallback keeps that choice dormant until TVE returns.
        self.selection_started = false;
        self.next_engine = engine;
        self.release(now, ReleaseReason::ManualEngine)
    }

    pub fn stop(&mut self, now: u64) -> Option<Command> {
        self.next_engine = Engine::System;
        self.next_stall_reconnected = false;
        self.pending_history = None;
        self.session = None;
        self.pending_end = Some("stopped");
        self.remaining.clear();
        if self.release_failed {
            self.release_failed = false;
            self.active = None;
            return None;
        }
        if self.active.is_some() {
            self.release(now, ReleaseReason::Stopped)
        } else {
            None
        }
    }

    #[cfg(test)]
    pub fn event(&mut self, id: u64, event: Event, now: u64) -> Option<Command> {
        self.handle_event(id, event, None, now)
    }

    fn handle_event(
        &mut self,
        id: u64,
        event: Event,
        code: Option<&str>,
        now: u64,
    ) -> Option<Command> {
        let pinned_engine = self.pinned_engine(&self.current_anchors);
        let attempt = self.active.as_mut().filter(|attempt| attempt.id == id)?;
        // A lifecycle hold must never mask release acknowledgement or its deadline.
        if !matches!(attempt.state, State::Releasing { .. }) {
            if event == Event::Suspended {
                attempt.suspended = true;
                attempt.measure_startup = false;
                return None;
            }
            if attempt.suspended {
                if event == Event::Resumed {
                    attempt.suspended = false;
                    match &mut attempt.state {
                        State::Starting { since } | State::Recovering { since } => *since = now,
                        State::Playing { last_output } => *last_output = now,
                        State::Releasing { .. } => unreachable!(),
                    }
                    attempt.first_output = attempt.first_output.map(|_| now);
                }
                return None;
            }
        }
        if event == Event::CaptionStartup {
            if attempt.engine == Engine::TvEngine && matches!(attempt.state, State::Starting { .. }) {
                attempt.caption_start = true;
                attempt.delayed_start = true;
            }
            return None;
        }
        if event == Event::SourceStarted {
            if attempt.engine == Engine::TvEngine
                && !attempt.source_started
                && let State::Starting { since } = &mut attempt.state
            {
                *since = now;
                attempt.source_started = true;
            }
            return None;
        }
        if event == Event::DelayedStartup {
            if attempt.engine == Engine::TvEngine
                && matches!(
                    attempt.state,
                    State::Starting { .. } | State::Recovering { .. }
                )
            {
                attempt.delayed_start = true;
            }
            return None;
        }
        if event == Event::RestartForCaptionDelay {
            let can_restart = matches!(
                attempt.state,
                State::Playing { .. } | State::Recovering { .. }
            ) || (attempt.delayed_start
                && matches!(attempt.state, State::Starting { .. }));
            if attempt.engine != Engine::TvEngine || !can_restart {
                return None;
            }
            if let Some(session) = &mut self.session {
                session.restart_current(&attempt.line);
            } else {
                self.remaining.push(attempt.line.clone());
            }
            self.next_engine = Engine::TvEngine;
            return self.release(now, ReleaseReason::CaptionDelay);
        }
        // Preview frames neither confirm a line nor keep a failed stream alive.
        let event = if event == Event::Preview {
            Event::Tick
        } else {
            event
        };
        let failed = match (&attempt.state, event) {
            (State::Releasing { .. }, _) => false,
            (State::Starting { since }, Event::Tick) => {
                let budget = if attempt.caption_start && !attempt.source_started {
                    // The native warmup has its own deadline before source I/O starts.
                    125_000
                } else if attempt.delayed_start {
                    32_000
                } else if attempt.engine == Engine::System && attempt.fallback_used {
                    7_000
                } else {
                    12_000
                };
                now.saturating_sub(*since) >= budget
            }
            (State::Recovering { since }, Event::Tick) => {
                // TVE enforces its own media deadline. The outer watchdog also
                // needs to allow for the existing, at most ten-second preroll.
                let budget = if attempt.delayed_start {
                    22_000
                } else {
                    12_000
                };
                now.saturating_sub(*since) >= budget
            }
            (State::Playing { last_output }, Event::Tick) => {
                now.saturating_sub(*last_output) >= 10000
            }
            (_, Event::Failure | Event::SourceFailure) => true,
            _ => false,
        };
        if failed
            && event == Event::Failure
            && code == Some("stream-complete")
            && matches!(attempt.state, State::Playing { .. })
        {
            // The system player observed the end of a finite item. Do not
            // restart it or count natural completion against the route.
            self.pending_end = Some("completed");
            self.pending_history = None;
            self.remaining.clear();
            return self.release(now, ReleaseReason::Completed);
        }
        if failed {
            let is_caption_pipeline_failure = code.is_some_and(|c| {
                let stage = c.split('|').next().unwrap_or(c);
                matches!(
                    stage,
                    "caption-start-recognition"
                        | "caption-start-unavailable"
                        | "caption-start-unstable"
                )
            });
            if matches!(attempt.state, State::Starting { .. } | State::Recovering { .. })
                && is_caption_pipeline_failure
            {
                self.feedback.caption_start_failed(code);
                self.pending_end = Some("caption-start-unavailable");
                self.pending_history = None;
                self.remaining.clear();
                return self.release(now, ReleaseReason::MediaFailure);
            }
            let fault = self
                .feedback
                .failed(attempt.engine, &attempt.state, event, code);
            let tvengine_startup_expired = attempt.engine == Engine::TvEngine
                && matches!(attempt.state, State::Starting { .. })
                && event == Event::Failure
                && code.is_some_and(|c| {
                    let trimmed = c.trim();
                    trimmed.eq_ignore_ascii_case("expired")
                        || trimmed.eq_ignore_ascii_case("native-8")
                });
            let skip_decoder = fault.skip_decoder_retry()
                || tvengine_startup_expired
                || (event == Event::SourceFailure && code.is_none());
            let transient = fault.transient() || tvengine_startup_expired;
            let failed_route = if transient {
                None
            } else if skip_decoder {
                recent::source_key(&attempt.line)
            } else {
                recent::key(&attempt.line, attempt.engine)
            };
            let tvengine_midstream_reconnect = attempt.engine == Engine::TvEngine
                && matches!(attempt.state, State::Playing { .. })
                && event == Event::Failure
                && !attempt.stall_reconnected
                && (matches!(
                    fault,
                    feedback::Fault::Transfer
                        | feedback::Fault::NetworkTimeout
                        | feedback::Fault::Ended
                ) || code.is_some_and(|value| value.eq_ignore_ascii_case("invalididentity")));
            if tvengine_midstream_reconnect {
                // Reset the host and reload the manifest and initialization
                // before reusing a line whose active media binding was rejected.
                self.next_engine = Engine::TvEngine;
                self.next_stall_reconnected = true;
                self.next_fallback_used = attempt.fallback_used;
                if let Some(session) = &mut self.session {
                    session.restart_current(&attempt.line);
                } else {
                    self.remaining.push(attempt.line.clone());
                }
            } else if skip_decoder {
                // An explicit server response or a connection failure cannot
                // be repaired with a different decoder. Only penalize the
                // route beyond this selection for non-transient failures.
                let identity = attempt.identity;
                if let Some(session) = &mut self.session {
                    session.failed(&attempt.line);
                    self.next_engine = session.preferred_engine;
                } else {
                    self.next_engine = attempt.engine;
                }
                if !transient {
                    self.stable.retain(|k| *k != identity);
                    let entry = self.line_stat_mut(identity);
                    entry.stable = false;
                    entry.failed = true;
                    entry.fail_count = entry.fail_count.saturating_add(1);
                    entry.source_retry_after = now.saturating_add(30_000);
                }
            } else if attempt.engine == Engine::TvEngine
                && !attempt.fallback_used
                && !attempt.caption_start
                && !attempt.delayed_start
                && system_fallback_allowed()
            {
                // A decoder/format failure does not disqualify the provider; fall back to System on the same line.
                self.next_engine = Engine::System;
                self.next_fallback_used = true;
                if let Some(session) = &mut self.session {
                    session.restart_current(&attempt.line);
                } else {
                    self.remaining.push(attempt.line.clone());
                }
            } else if attempt.retry_with_automatic_engine
                && let Some(session) = &mut self.session
            {
                self.next_engine = Engine::TvEngine;
                session.preferred_engine = self.next_engine;
                session.restart_current(&attempt.line);
            } else if attempt.engine == Engine::System
                && matches!(attempt.state, State::Playing { .. })
                && event == Event::Tick
                && !attempt.stall_reconnected
            {
                // System player has no internal reconnect on live stalls; allow one
                // reconnect on the same line after playback was already established.
                self.next_engine = Engine::System;
                self.next_stall_reconnected = true;
                // Reconnecting System does not grant a second fallback to a
                // player which already failed on this very same request.
                self.next_fallback_used = attempt.fallback_used;
                if let Some(session) = &mut self.session {
                    session.restart_current(&attempt.line);
                } else {
                    self.remaining.push(attempt.line.clone());
                }
            } else if attempt.engine == Engine::System
                && self.session.is_some()
                && !attempt.fallback_used
                && pinned_engine != Some(Engine::System)
            {
                // An unpinned System attempt can fall back once to TVEngine.
                self.next_engine = Engine::TvEngine;
                self.next_fallback_used = true;
                if let Some(session) = &mut self.session {
                    session.restart_current(&attempt.line);
                } else {
                    self.remaining.push(attempt.line.clone());
                }
            } else {
                let identity = attempt.identity;
                if let Some(session) = &mut self.session {
                    session.failed(&attempt.line);
                    self.next_engine = session.preferred_engine;
                }
                if !fault.transient() {
                    self.stable.retain(|k| *k != identity);
                    let entry = self.line_stat_mut(identity);
                    entry.stable = false;
                    entry.failed = true;
                    entry.fail_count = entry.fail_count.saturating_add(1);
                }
            }
            let reason = if matches!(event, Event::Failure | Event::SourceFailure) {
                ReleaseReason::MediaFailure
            } else {
                ReleaseReason::NoOutput
            };
            if let Some(key) = failed_route {
                self.remember_route(key, None);
            }
            return self.release(now, reason);
        }
        match (&mut attempt.state, event) {
            (State::Releasing { .. }, Event::Released) => {
                self.active = None;
                if self.release_failed {
                    self.release_failed = false;
                    return None;
                }
                if let Some(reason) = self.pending_end.take() {
                    return Some(self.feedback.end(reason));
                }
                Some(self.start(now))
            }
            (State::Releasing { since }, Event::Tick)
                if !self.release_failed && now.saturating_sub(*since) >= 3_000 =>
            {
                self.remaining.clear();
                self.pending_history = None;
                self.release_failed = true;
                Some(self.feedback.end("releaseFailed"))
            }
            (State::Releasing { .. }, _) => None,
            // TVE can start its one internal reconnect just before our stall
            // deadline. Give that attempt a bounded startup window, without
            // publishing a second playback success or extending it on repeats.
            (State::Playing { .. }, Event::Recovering) if attempt.engine == Engine::TvEngine => {
                attempt.state = State::Recovering { since: now };
                attempt.delayed_start = false;
                attempt.first_output = None;
                None
            }
            (State::Recovering { .. }, Event::Output) => {
                attempt.state = State::Playing { last_output: now };
                attempt.first_output = Some(now);
                None
            }
            (State::Starting { since }, Event::Output) => {
                self.feedback.playing();
                let startup_ms = now.saturating_sub(*since).min(u32::MAX as u64) as u32;
                let key = attempt.identity;
                let engine = attempt.engine;
                let route = recent::key(&attempt.line, engine);
                if let Some(session) = &mut self.session {
                    session.preferred_engine = engine;
                }
                let measure_startup = !attempt.delayed_start && attempt.measure_startup;
                attempt.first_output = Some(now);
                attempt.state = State::Playing { last_output: now };
                let entry = self.line_stat_mut(key);
                if measure_startup {
                    entry.startup_ms = Some(match entry.startup_ms {
                        Some(prev) => ((prev as u64 * 3 + startup_ms as u64) / 4) as u32,
                        None => startup_ms,
                    });
                }
                entry.failed = false;
                entry.source_retry_after = 0;
                entry.fail_count = 0;
                if let Some(key) = route {
                    self.remember_route(key, Some((engine, startup_ms)));
                }
                Some(Command::Playing { attempt: id })
            }
            (State::Playing { last_output }, Event::Output) => {
                *last_output = now;
                if attempt
                    .first_output
                    .is_some_and(|t| now.saturating_sub(t) >= 30000)
                {
                    let key = attempt.identity;
                    attempt.first_output = None;
                    attempt.stall_reconnected = false;
                    self.feedback.stable();
                    let entry = self.line_stat_mut(key);
                    entry.stable = true;
                    entry.failed = false;
                    entry.fail_count = 0;
                    if self.optimize {
                        self.stable.retain(|k| *k != key);
                        self.stable.push_front(key);
                        self.stable.truncate(256);
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn release(&mut self, now: u64, reason: ReleaseReason) -> Option<Command> {
        let attempt = self.active.as_mut()?;
        if matches!(attempt.state, State::Releasing { .. }) {
            return None;
        }
        attempt.state = State::Releasing { since: now };
        Some(Command::Release {
            attempt: attempt.id,
            reason,
        })
    }

    fn start(&mut self, now: u64) -> Command {
        let Some(line) = self.remaining.pop() else {
            self.pending_history = None;
            return self.feedback.end("exhausted");
        };
        self.next_attempt += 1;
        let id = self.next_attempt;
        let engine = std::mem::take(&mut self.next_engine);
        self.active = Some(Attempt {
            engine,
            line: line.clone(),
            identity: identity(&line),
            suspended: false,
            first_output: None,
            measure_startup: true,
            delayed_start: false,
            caption_start: false,
            source_started: false,
            retry_with_automatic_engine: false,
            stall_reconnected: std::mem::take(&mut self.next_stall_reconnected),
            fallback_used: std::mem::take(&mut self.next_fallback_used),
            id,
            state: State::Starting { since: now },
        });
        Command::Start {
            recovery: self.feedback.start(routes::request_key(&line), engine),
            continuing: std::mem::replace(&mut self.selection_started, true),
            engine,
            attempt: id,
            address: line.address.clone(),
            credential_ref: line.credential_ref.as_deref().map(str::to_owned),
            agent_ref: line.agent_ref.as_deref().map(str::to_owned),
            source: line.source_name.to_string(),
            source_slot: line.source_slot,
        }
    }
}
