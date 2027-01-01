// A session owns only its current identity and bounded failure evidence.
// Re-resolve against the published projection after release, never on frame ticks.
use super::*;
use crate::catalog::{Channel, RawChannel, Selection};
use std::hash::{Hash, Hasher};

const MAX_FAILURES: usize = 8;
const COOLDOWN_MS: u64 = 60_000;
// Only reached after all usable local routes are exhausted. This is a single
// budget for the whole refresh, not an allowance for each subscription.
const RESCUE_MS: u64 = 4_000;
const MULTI_RESCUE_MS: u64 = 6_000;

pub(super) fn request_key(line: &Line) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    // M3U URLs already contain the request. Xtream IDs need the account.
    (&line.address, &line.credential_ref).hash(&mut hash);
    hash.finish()
}

pub(super) struct Session {
    pub(super) preferred_engine: Engine,
    anchor: String,
    canonical_id: Option<String>,
    slot: u32,
    account: Option<String>,
    original: bool,
    failed: Vec<u64>,
    rescued: bool,
    recheck: bool,
    restart: Option<u64>,
    waiting: Option<(u64, u64)>,
}

fn account(line: &Line) -> Option<&str> {
    line.credential_ref.as_deref().or(line.agent_ref.as_deref())
}

impl Session {
    pub(super) fn new(selection: &Selection<'_>, line: &Line, preferred_engine: Engine) -> Self {
        let mut session = Self {
            preferred_engine,
            anchor: String::new(),
            canonical_id: None,
            slot: line.source_slot,
            account: None,
            original: selection.original,
            failed: Vec::new(),
            rescued: false,
            recheck: false,
            restart: None,
            waiting: None,
        };
        session.follow(selection, line);
        session
    }

    fn follow(&mut self, selection: &Selection<'_>, line: &Line) {
        self.recheck = false;
        self.slot = line.source_slot;
        self.account = account(line).map(str::to_owned);
        self.canonical_id = (!selection.original).then(|| selection.id.to_owned());
        self.anchor = selection
            .origins
            .iter()
            .find(|o| std::ptr::eq(o.line.as_ref(), line))
            .or_else(|| selection.origins.iter().find(|o| o.slot == self.slot))
            .map_or_else(
                || selection.anchors.first().cloned().unwrap_or_default(),
                |o| o.anchor.clone(),
            );
    }

    fn visible<'a>(&self, channels: &'a [Channel], raw: &'a [RawChannel]) -> Option<&'a str> {
        if let Some(row) = raw.iter().find(|r| {
            r.origin.slot == self.slot
                && r.origin.anchor == self.anchor
                && account(&r.origin.line) == self.account.as_deref()
        }) {
            return Some(if self.original {
                &row.id
            } else {
                &row.canonical_id
            });
        }
        // Within the same subscription (slot + account), a merged channel's
        // rotating or duplicate entry may receive a new entry_id on refresh.
        // Keep the session bound only if the same visible canonical channel
        // is still backed by that exact subscription; never borrow another slot.
        if !self.original
            && self.account.is_some()
            && let Some(canonical_id) = self.canonical_id.as_deref()
            && let Some(channel) = channels.iter().find(|c| c.id == canonical_id)
            && channel
                .programme_origins
                .iter()
                .any(|o| o.slot == self.slot && account(&o.line) == self.account.as_deref())
        {
            return Some(channel.id.as_str());
        }
        None
    }

    pub(super) fn failed(&mut self, line: &Line) {
        self.failed.push(request_key(line));
    }

    pub(super) fn restart_current(&mut self, line: &Line) {
        self.restart = Some(request_key(line));
    }
}

impl Playback {
    pub fn catalog_changed(&mut self) {
        if let Some(session) = &mut self.session {
            session.recheck = true;
        }
    }

    pub fn binding(
        &self,
        channels: &[Channel],
        raw: &[RawChannel],
        original: bool,
    ) -> serde_json::Value {
        let channel = self
            .session
            .as_ref()
            .filter(|s| s.original == original)
            .and_then(|s| s.visible(channels, raw));
        serde_json::json!({"playback_binding":{"id":channel,"stop":channel.is_none()}})
    }

    pub(crate) fn is_playing_source(
        &self,
        id: &str,
        original: bool,
        slot: u32,
        channels: &[Channel],
        raw: &[RawChannel],
    ) -> bool {
        self.active.as_ref().is_some_and(|active| {
            active.line.source_slot == slot && matches!(active.state, State::Playing { .. })
        }) && self.session.as_ref().is_some_and(|session| {
            session.original == original && session.visible(channels, raw) == Some(id)
        })
    }

    pub fn routed_event(
        &mut self,
        id: u64,
        event: Event,
        failure_code: Option<&str>,
        now: u64,
        channels: &[Channel],
        raw: &[RawChannel],
    ) -> Option<Command> {
        // A summary may arrive before either platform has rebuilt its menus.
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.id == id && !matches!(a.state, State::Releasing { .. }))
            && let Some(session) = &mut self.session
            && std::mem::take(&mut session.recheck)
            && session.visible(channels, raw).is_none()
        {
            self.pending_history = None;
            return self.release(now, ReleaseReason::SourceRevoked);
        }
        if let Some((token, deadline)) = self.session.as_ref().and_then(|s| s.waiting) {
            if event == Event::Tick && now >= deadline {
                return Some(self.exhausted());
            }
            if token != id || event != Event::Refreshed {
                return None;
            }
            if now >= deadline {
                return Some(self.exhausted());
            }
        } else if event == Event::Released
            && self.session.is_some()
            && !self.release_failed
            && self.pending_end.is_none()
            && self
                .active
                .as_ref()
                .is_some_and(|a| a.id == id && matches!(a.state, State::Releasing { .. }))
        {
            self.active = None;
        } else {
            return self.handle_event(id, event, failure_code, now);
        }
        self.remaining.clear();
        let session = self.session.as_mut()?;
        session.waiting = None;
        let Some(selection) = session
            .visible(channels, raw)
            .and_then(|key| crate::catalog::lookup(channels, raw, key).ok())
        else {
            self.pending_history = None;
            return Some(self.feedback.end("revoked"));
        };
        if session.failed.len() >= MAX_FAILURES {
            return Some(self.exhausted());
        }
        let preferred = if session.failed.is_empty() {
            Some(session.slot)
        } else if selection.original {
            None
        } else {
            self.pinned_source(&selection.anchors)
        };
        let mut candidates = selection.lines.to_vec();
        self.rank_with_samples(&mut candidates, Some(self.next_engine));
        if let Some(slot) = preferred {
            candidates.sort_by_key(|line| line.source_slot != slot);
        }
        let restart = self.session.as_mut()?.restart.take();
        if let Some(key) = restart
            && let Some(index) = candidates.iter().position(|line| request_key(line) == key)
        {
            candidates[..=index].rotate_right(1);
        }
        let session = self.session.as_ref()?;
        let next = candidates.iter().find(|line| {
            let key = request_key(line);
            // Preserve the selected route and its decoder fallback.
            !session.failed.contains(&key)
                && (restart == Some(key)
                    || session.failed.is_empty()
                    || !self.source_cooling(line, now))
        });
        let session = self.session.as_mut()?;
        if let Some(line) = next {
            session.follow(&selection, line);
            self.remaining.push(line.clone());
            return Some(self.start(now));
        }
        if !session.rescued {
            let mut slots = Vec::new();
            for origin in selection.origins {
                let slot = origin.slot;
                if account(&origin.line).is_some()
                    && !slots.contains(&slot)
                    && self.cooldown.get(&slot).is_none_or(|until| now >= *until)
                {
                    slots.push(slot);
                    self.cooldown.insert(slot, now.saturating_add(COOLDOWN_MS));
                }
            }
            if !slots.is_empty() {
                let timeout_ms = if slots.len() == 1 {
                    RESCUE_MS
                } else {
                    MULTI_RESCUE_MS
                };
                session.rescued = true;
                session.waiting = Some((id, now.saturating_add(timeout_ms)));
                return Some(Command::Refresh {
                    attempt: id,
                    slots,
                    timeout_ms,
                });
            }
        }
        Some(self.exhausted())
    }

    fn exhausted(&mut self) -> Command {
        self.pending_history = None;
        // Retain the identity for an explicit user retry, never a delayed callback.
        if let Some(session) = &mut self.session {
            session.waiting = None;
        }
        self.feedback.end("exhausted")
    }

    pub(super) fn refreshing(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.waiting.is_some())
    }
}
