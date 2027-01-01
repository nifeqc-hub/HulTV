// FFI ownership: one catalog connection, one playback state machine. Published
// routes share the catalog's allocations. Never wait for business work under routes.
use super::*;
use crate::requests::Request;
use std::sync::atomic::{AtomicBool, Ordering};

type Result<T> = std::result::Result<T, &'static str>;

pub struct Runtime {
    translation: Mutex<translation::TextSession>,
    subtitles: Mutex<subtitles::Timeline>,
    business: Mutex<Core>,
    playback: Arc<Mutex<Playback>>,
    routes: Mutex<Routes>,
    resume_only: AtomicBool,
}

struct Routes {
    channels: Arc<Vec<Channel>>,
    raw: Arc<Vec<catalog::RawChannel>>,
    restoring: bool,
    deferred: Option<String>,
    deferred_pins: std::collections::VecDeque<(Vec<String>, Option<u32>)>,
    deferred_engines: std::collections::VecDeque<(Vec<String>, Option<playback::Engine>)>,
    deferred_routes: std::collections::VecDeque<playback::RouteUpdate>,
}

pub(super) struct ControlOutcome {
    pub command: Option<Command>,
    pub history: Option<String>,
    pub pin: Option<(Vec<String>, Option<u32>)>,
    pub engine_pin: Option<(Vec<String>, Option<playback::Engine>)>,
    route_update: Option<playback::RouteUpdate>,
}

pub(super) fn control(
    input: Request,
    channels: &[Channel],
    raw: &[catalog::RawChannel],
    playback: &Mutex<Playback>,
) -> Result<ControlOutcome> {
    let mut player = playback.lock().map_err(|_| "internalError")?;
    let mut pin = None;
    let mut engine_pin = None;
    let command = match input {
        Request::Select { id, now } => {
            player.select_channel(catalog::lookup(channels, raw, &id)?, None, now)?
        }
        Request::SelectSource { id, source, now } => {
            let selection = catalog::lookup(channels, raw, &id)?;
            if source
                .is_some_and(|slot| !selection.lines.iter().any(|line| line.source_slot == slot))
            {
                return Err("channelUnavailable");
            }
            let mut anchors = selection.anchors.to_vec();
            if let Some(slot) = source
                && let Some(origin) = selection.origins.iter().find(|o| o.slot == slot)
                && let Some(pos) = anchors.iter().position(|a| a == &origin.anchor)
            {
                anchors.swap(0, pos);
            }
            if !selection.original {
                player.set_pinned_source(&anchors, source);
                pin = Some((anchors, source));
            }
            if source.is_some_and(|slot| {
                player.is_playing_source(&id, selection.original, slot, channels, raw)
            }) {
                None
            } else {
                player.select_channel(selection, source, now)?
            }
        }
        Request::RetryEngine { id, engine, now } => {
            if !player.is_idle() {
                return Ok(ControlOutcome {
                    command: None,
                    history: None,
                    pin: None,
                    engine_pin: None,
                    route_update: None,
                });
            }
            let selection = catalog::lookup(channels, raw, &id)?;
            let anchors = selection.anchors.to_vec();
            player.set_pinned_engine(&anchors, Some(engine));
            engine_pin = Some((anchors, Some(engine)));
            player.select_with_engine(selection, None, engine, now)?
        }
        Request::SwitchEngine { engine, now } => {
            let cmd = player.switch_engine(engine, now);
            let anchors = player.current_anchors();
            if !anchors.is_empty() && !player.is_idle() {
                player.set_pinned_engine(&anchors, Some(engine));
                engine_pin = Some((anchors, Some(engine)));
            }
            cmd
        }
        Request::ClearPlaybackPreference {
            id,
            player: clear_engine,
        } => {
            let selection = catalog::lookup(channels, raw, &id)?;
            let anchors = selection.anchors.to_vec();
            if clear_engine {
                player.set_pinned_engine(&anchors, None);
                engine_pin = Some((anchors, None));
            } else if !selection.original {
                player.set_pinned_source(&anchors, None);
                pin = Some((anchors, None));
            }
            None
        }
        Request::Stop { now } => player.stop(now),
        Request::Media {
            attempt,
            event,
            failure_code,
            now,
        } => player.routed_event(attempt, event, failure_code.as_deref(), now, channels, raw),
        _ => return Err("invalidRequest"),
    };
    let history = if matches!(command, Some(Command::Playing { .. })) {
        player.take_history()
    } else {
        None
    };
    Ok(ControlOutcome {
        command,
        history,
        pin,
        engine_pin,
        route_update: player.take_route_update(),
    })
}

fn canonical<'a>(channels: &'a [Channel], anchor: &str) -> Option<&'a str> {
    channels
        .iter()
        .find(|c| !c.adult && c.anchors.iter().any(|a| a == anchor))
        .map(|c| c.id.as_str())
}

impl Core {
    pub(super) fn save_history(&self, anchor: &str, reply: &mut Value) {
        let Some(channel) = self
            .channels
            .iter()
            .find(|c| !c.adult && c.anchors.iter().any(|a| a == anchor))
        else {
            return;
        };
        match self.catalog.remember_channel(anchor) {
            Ok(changed) => {
                if !self.resume_only
                    && let Some(version) = self.projection_data_version
                {
                    self.catalog
                        .remember_resume(anchor, channel, &self.display, version);
                }
                if changed {
                    reply["history"] = json!({"last_channel":channel.id});
                    if let Some(personal) = reply.get_mut("personal") {
                        personal["last_channel"] = json!(channel.id);
                    }
                }
            }
            Err(_) => reply["history_failed"] = json!(true),
        }
    }
}

impl Runtime {
    pub(super) fn new(core: Core) -> Self {
        Self {
            subtitles: Mutex::default(),
            translation: Mutex::default(),
            playback: core.playback.clone(),
            routes: Mutex::new(Routes {
                channels: core.channels.clone(),
                raw: core.raw_channels.clone(),
                restoring: false,
                deferred: None,
                deferred_pins: std::collections::VecDeque::new(),
                deferred_engines: std::collections::VecDeque::new(),
                deferred_routes: std::collections::VecDeque::new(),
            }),
            resume_only: AtomicBool::new(core.resume_only),
            business: Mutex::new(core),
        }
    }

    pub(super) fn request(&self, input: Request) -> Result<Value> {
        if self.resume_only.load(Ordering::Acquire)
            && let Request::Select { id, .. }
            | Request::SelectSource { id, .. }
            | Request::RetryEngine { id, .. }
            | Request::ClearPlaybackPreference { id, .. }
            | Request::ChannelSources { id } = &input
        {
            self.validate_early_selection(id)?;
        }
        match input {
            Request::Translation { input } => self
                .translation
                .lock()
                .map_err(|_| "internalError")?
                .apply(input),
            Request::SubtitleOptions { source } => subtitles::hls::options(&source),
            Request::Update { input } => super::update::apply(input),
            Request::SpeechModels { input } => super::speech_models::apply(input),
            Request::Subtitles { input } => {
                // Never take a catalog/route lock or hold playback during text processing.
                let mut timeline = self.subtitles.lock().map_err(|_| "internalError")?;
                if !input.is_close()
                    && !self
                        .playback
                        .lock()
                        .map_err(|_| "internalError")?
                        .accepts_output(input.attempt())
                {
                    return Err("stalePlayback");
                }
                timeline.apply(*input)
            }
            Request::PlaybackBinding { .. }
            | Request::ChannelSources { .. }
            | Request::Select { .. }
            | Request::SelectSource { .. }
            | Request::RetryEngine { .. }
            | Request::SwitchEngine { .. }
            | Request::ClearPlaybackPreference { .. }
            | Request::Stop { .. }
            | Request::Media { .. } => self
                .live(input, false)
                .map(|reply| reply.unwrap_or(Value::Null)),
            _ => self.business_request(input),
        }
    }

    fn validate_early_selection(&self, id: &str) -> Result<()> {
        let mut core = self.business.lock().map_err(|_| "internalError")?;
        if !core.resume_only {
            return Ok(());
        }
        let current = core.catalog.data_version().ok();
        if current.is_some()
            && current == core.projection_data_version
            && core
                .channels
                .first()
                .is_some_and(|channel| channel.id == id)
        {
            return Ok(());
        }
        let result = core.complete_catalog().map(|_| Value::Null);
        self.finish(core, result, false).map(|_| ())
    }

    pub(super) fn snapshot_bytes(&self, compact: bool) -> Result<Vec<u8>> {
        let mut core = self.business.lock().map_err(|_| "internalError")?;
        let snapshot = core
            .complete_catalog()
            .and_then(|()| {
                core.snapshot_fields(
                    &core.channels,
                    &core.raw_channels,
                    &core.channel_rules,
                    core.catalog_version,
                    compact,
                )
            })
            .and_then(|fields| serde_json::to_vec(&fields).map_err(|_| "internalError"));
        let patch = snapshot
            .as_ref()
            .map(|_| json!({"personal":{}}))
            .map_err(|error| *error);
        let history = self.finish(core, patch, false)?;
        let bytes = snapshot?;
        if history.get("history").is_none() && history.get("history_failed").is_none() {
            return Ok(bytes);
        }
        // Only rebuild the JSON tree when a first-frame report arrived during serialization.
        let mut reply: Value = serde_json::from_slice(&bytes).map_err(|_| "internalError")?;
        if let Some(last) = history["personal"].get("last_channel") {
            reply["personal"]["last_channel"] = last.clone();
            reply["history"] = history["history"].clone();
        }
        if let Some(failed) = history.get("history_failed") {
            reply["history_failed"] = failed.clone();
        }
        serde_json::to_vec(&reply).map_err(|_| "internalError")
    }

    pub(super) fn media_tick(&self, attempt: u64, now: u64) -> Result<Option<Value>> {
        self.live(
            Request::Media {
                failure_code: None,
                attempt,
                event: playback::Event::Tick,
                now,
            },
            true,
        )
    }

    fn live(&self, input: Request, omit_empty: bool) -> Result<Option<Value>> {
        let mut routes = self.routes.lock().map_err(|_| "internalError")?;
        if routes.restoring {
            return Err("backupBusy");
        }
        if let Request::PlaybackBinding { original } = input {
            return Ok(Some(
                self.playback.lock().map_err(|_| "internalError")?.binding(
                    &routes.channels,
                    &routes.raw,
                    original,
                ),
            ));
        }
        if let Request::ChannelSources { id } = input {
            return Core::channel_sources(&routes.channels, &routes.raw, &self.playback, id)
                .map(Some);
        }
        let outcome = control(input, &routes.channels, &routes.raw, &self.playback)?;
        let history = outcome
            .history
            .filter(|anchor| canonical(&routes.channels, anchor).is_some());
        if let Some(pin) = outcome.pin {
            routes.deferred_pins.push_back(pin);
        }
        if let Some(engine_pin) = outcome.engine_pin {
            routes.deferred_engines.push_back(engine_pin);
        }
        let route_pending = if let Some(update) = outcome.route_update
            && canonical(&routes.channels, &update.anchor).is_some()
        {
            if routes.deferred_routes.len() == 64 {
                routes.deferred_routes.pop_front();
            }
            routes.deferred_routes.push_back(update);
            true
        } else {
            false
        };
        let needs_history = history.is_some()
            || !routes.deferred_pins.is_empty()
            || !routes.deferred_engines.is_empty();
        if omit_empty && outcome.command.is_none() && !route_pending && !needs_history {
            return Ok(None);
        }
        let mut reply = json!({"command":outcome.command});
        if route_pending {
            reply["recent_route_pending"] = json!(true);
        }
        if !needs_history {
            return Ok(Some(reply));
        }
        // A writer already owns the catalog. It will commit the most recent first
        // frame or source pin before releasing it. Never queue ticks, frames or copies of routes.
        match self.business.try_lock() {
            Ok(core) => {
                if let Some(anchor) = history {
                    routes.deferred = Some(anchor);
                }
                drop(routes);
                self.finish(core, Ok(reply), false).map(Some)
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                if let Some(anchor) = history {
                    reply["history"] = json!({"last_channel":canonical(&routes.channels,&anchor)});
                    routes.deferred = Some(anchor);
                }
                Ok(Some(reply))
            }
            Err(_) => {
                reply["history_failed"] = json!(true);
                Ok(Some(reply))
            }
        }
    }

    fn business_request(&self, input: Request) -> Result<Value> {
        let mut core = self.business.lock().map_err(|_| "internalError")?;
        let bootstrap_request = match &input {
            Request::Startup {
                language,
                show_adult,
            } => *language == core.display.language && *show_adult == core.display.show_adult,
            Request::Optimize { .. }
            | Request::DefaultPlaybackEngine { .. }
            | Request::FlushRecentRoutes
            | Request::TrimMemory
            | Request::ChannelNavigation {
                enabled: None,
                legacy_enabled: Some(_),
            } => true,
            _ => false,
        };
        if !bootstrap_request && let Err(error) = core.complete_catalog() {
            return self.finish(core, Err(error), false);
        }
        if matches!(input, Request::FlushRecentRoutes) {
            let updates = {
                let mut routes = self.routes.lock().map_err(|_| "internalError")?;
                std::mem::take(&mut routes.deferred_routes)
            };
            for update in updates {
                if canonical(&core.channels, &update.anchor).is_some() {
                    let _ = core.catalog.store_route_sample(update);
                }
            }
        }
        let restore = matches!(input, Request::RestoreBackup { .. });
        if restore {
            let mut routes = self.routes.lock().map_err(|_| "internalError")?;
            if self.playback.lock().map_err(|_| "internalError")?.is_idle() {
                routes.restoring = true;
            } else {
                drop(routes);
                return self.finish(core, Err("backupBusy"), false);
            }
        }
        let reply = core.request(input);
        self.finish(core, reply, restore)
    }

    fn finish(
        &self,
        mut core: std::sync::MutexGuard<'_, Core>,
        mut reply: Result<Value>,
        restore: bool,
    ) -> Result<Value> {
        loop {
            let mut routes = self.routes.lock().map_err(|_| "internalError")?;
            if let Some((anchors, slot)) = routes.deferred_pins.pop_front() {
                drop(routes);
                let _ = core.catalog.set_pinned_source(&anchors, slot);
                continue;
            }
            if let Some((anchors, engine)) = routes.deferred_engines.pop_front() {
                drop(routes);
                let _ = core.catalog.set_pinned_engine(&anchors, engine);
                continue;
            }
            if let Some(anchor) = routes.deferred.take() {
                drop(routes);
                if let Ok(value) = &mut reply {
                    core.save_history(&anchor, value);
                } else {
                    // Preserve the original request error even if history storage failed.
                    if canonical(&core.channels, &anchor).is_some() {
                        let _ = core.catalog.remember_channel(&anchor);
                    }
                }
                continue;
            }
            if restore {
                routes.restoring = false;
            }
            let old = if !Arc::ptr_eq(&routes.channels, &core.channels) {
                // Mark once at publication. No directory scan under the writer lock.
                self.playback
                    .lock()
                    .map_err(|_| "internalError")?
                    .catalog_changed();
                Some((
                    std::mem::replace(&mut routes.channels, core.channels.clone()),
                    std::mem::replace(&mut routes.raw, core.raw_channels.clone()),
                ))
            } else {
                None
            };
            self.resume_only.store(core.resume_only, Ordering::Release);
            // Release in this order so a first frame cannot be stranded after the drain.
            drop(core);
            drop(routes);
            drop(old);
            return reply;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    fn import(slot: u32, suffix: &str) -> Request {
        Request::Import {
            slot,
            name: format!("source-{slot}"),
            namespace: "tv".into(),
            base: None,
            text: format!(
                "#EXTM3U\n#EXTINF:-1 tvg-id=\"a\",Alpha\nhttps://example.invalid/{suffix}/a\n#EXTINF:-1 tvg-id=\"b\",Beta\nhttps://example.invalid/{suffix}/b"
            ),
        }
    }

    #[test]
    fn recent_success_overrides_failed_pins_after_reopen() {
        let file =
            std::env::temp_dir().join(format!("iptv-recent-route-{}.sqlite", std::process::id()));
        let path = file.to_str().unwrap();
        let runtime = Runtime::new(Core::open(path).unwrap());
        runtime.request(import(1, "one")).unwrap();
        let snapshot = runtime.request(import(2, "two")).unwrap();
        let id = snapshot["channels"][0]["id"].as_str().unwrap();
        let go = |runtime: &Runtime| {
            runtime
                .request(Request::Select {
                    id: id.into(),
                    now: 1,
                })
                .unwrap()
        };
        let first_slot = go(&runtime)["command"]["source_slot"].as_u64().unwrap();
        let media = |attempt, event, now| {
            runtime
                .request(Request::Media {
                    failure_code: None,
                    attempt,
                    event,
                    now,
                })
                .unwrap()
        };

        assert_eq!(
            media(1, Event::SourceFailure, 2)["recent_route_pending"],
            true
        );
        let next = media(1, Event::Released, 3);
        let working_slot = next["command"]["source_slot"].as_u64().unwrap();
        assert_ne!(working_slot, first_slot);
        assert_eq!(next["command"]["engine"], "tvEngine");
        media(2, Event::Failure, 4);
        let fallback = media(2, Event::Released, 5);
        assert_eq!(fallback["command"]["source_slot"], working_slot);
        assert_eq!(fallback["command"]["engine"], "system");
        assert!(media(3, Event::Preview, 6)["recent_route_pending"].is_null());
        assert_eq!(media(3, Event::Output, 105)["recent_route_pending"], true);
        runtime.request(Request::FlushRecentRoutes).unwrap();
        assert_eq!(
            runtime
                .business
                .lock()
                .unwrap()
                .catalog
                .load_route_samples()
                .unwrap()
                .len(),
            3
        );
        drop(runtime);

        let mut core = Core::open(path).unwrap();
        let anchors = core
            .channels
            .iter()
            .find(|channel| channel.id == id)
            .unwrap()
            .anchors
            .clone();
        core.catalog
            .set_pinned_source(&anchors, Some(first_slot as u32))
            .unwrap();
        core.catalog
            .set_pinned_engine(&anchors, Some(playback::Engine::TvEngine))
            .unwrap();
        drop(core);
        let runtime = Runtime::new(Core::open(path).unwrap());
        let remembered = go(&runtime);
        assert_eq!(remembered["command"]["source_slot"], working_slot);
        assert_eq!(remembered["command"]["engine"], "system");
        drop(runtime);

        let runtime = Runtime::new(Core::open(path).unwrap());
        runtime
            .request(Request::DefaultPlaybackEngine {
                engine: Some(playback::Engine::TvEngine),
            })
            .unwrap();
        let remembered = go(&runtime);
        assert_eq!(remembered["command"]["source_slot"], working_slot);
        assert_eq!(remembered["command"]["engine"], "system");
        drop(runtime);
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn default_player_only_seeds_unseen_channels_and_does_not_follow_a_failover() {
        use playback::Engine;
        let runtime = Runtime::new(Core::open(":memory:").unwrap());
        runtime.request(import(1, "one")).unwrap();
        let snapshot = runtime.request(import(2, "two")).unwrap();
        let select = |index: usize, now| {
            runtime
                .request(Request::Select {
                    id: snapshot["channels"][index]["id"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                    now,
                })
                .unwrap()
        };
        let media = |attempt, event, now| {
            runtime
                .request(Request::Media {
                    failure_code: None,
                    attempt,
                    event,
                    now,
                })
                .unwrap()
        };
        let set_default = |engine| {
            let reply = runtime
                .request(Request::DefaultPlaybackEngine {
                    engine: Some(engine),
                })
                .unwrap();
            assert!(reply["command"].is_null());
        };

        set_default(Engine::System);
        assert_eq!(select(0, 1)["command"]["engine"], "system");
        media(1, Event::Failure, 2);
        assert_eq!(
            media(1, Event::Released, 3)["command"]["engine"],
            "tvEngine"
        );
        media(2, Event::Output, 4);
        media(2, Event::SourceFailure, 5);
        let backup = media(2, Event::Released, 6);
        assert_eq!(backup["command"]["source_slot"], 2);
        assert_eq!(backup["command"]["engine"], "tvEngine");
        media(3, Event::Output, 7);

        // B has never played. It still uses System, then keeps it when the default changes.
        select(1, 8);
        assert_eq!(media(3, Event::Released, 9)["command"]["engine"], "system");
        media(4, Event::Output, 10);
        set_default(Engine::TvEngine);
        media(4, Event::SourceFailure, 11);
        assert_eq!(media(4, Event::Released, 12)["command"]["engine"], "system");
        media(5, Event::Output, 13);

        set_default(Engine::System);
        select(0, 14);
        assert_eq!(
            media(5, Event::Released, 15)["command"]["engine"],
            "tvEngine"
        );
        set_default(Engine::TvEngine);
        select(1, 16);
        assert_eq!(media(6, Event::Released, 17)["command"]["engine"], "system");
    }

    #[test]
    fn clearing_playback_preferences_keeps_the_current_attempt() {
        let mut core = Core::open(":memory:").unwrap();
        core.request(import(1, "one")).unwrap();
        let snapshot = core.request(import(2, "two")).unwrap();
        let id = snapshot["channels"][0]["id"].as_str().unwrap().to_owned();
        let anchors = core
            .channels
            .iter()
            .find(|row| row.id == id)
            .unwrap()
            .anchors
            .clone();
        core.catalog.set_pinned_source(&anchors, Some(2)).unwrap();
        core.catalog
            .set_pinned_engine(&anchors, Some(playback::Engine::System))
            .unwrap();
        core.playback
            .lock()
            .unwrap()
            .set_pinned_source(&anchors, Some(2));
        core.playback
            .lock()
            .unwrap()
            .set_pinned_engine(&anchors, Some(playback::Engine::System));
        let runtime = Runtime::new(core);
        runtime
            .request(Request::DefaultPlaybackEngine {
                engine: Some(playback::Engine::TvEngine),
            })
            .unwrap();
        let started = runtime
            .request(Request::Select {
                id: id.clone(),
                now: 1,
            })
            .unwrap();
        assert_eq!(started["command"]["engine"], "system");
        assert_eq!(started["command"]["source_slot"], 2);
        let attempt = started["command"]["attempt"].as_u64().unwrap();
        runtime
            .request(Request::Media {
                failure_code: None,
                attempt,
                event: Event::Output,
                now: 2,
            })
            .unwrap();
        for player in [true, false] {
            let reply = runtime
                .request(Request::ClearPlaybackPreference {
                    id: id.clone(),
                    player,
                })
                .unwrap();
            assert!(reply["command"].is_null());
        }
        let reply = runtime
            .request(Request::ChannelSources { id: id.clone() })
            .unwrap();
        assert!(reply["channel_source_details"]["pinned_engine"].is_null());
        assert!(reply["channel_source_details"]["pinned_slot"].is_null());
        assert!(runtime.playback.lock().unwrap().accepts_output(attempt));
        let release = runtime
            .request(Request::Media {
                failure_code: None,
                attempt,
                event: Event::Failure,
                now: 3,
            })
            .unwrap();
        assert_eq!(release["command"]["kind"], "release");
        assert_eq!(release["command"]["attempt"], attempt);
        let next = runtime
            .request(Request::Media {
                failure_code: None,
                attempt,
                event: Event::Released,
                now: 4,
            })
            .unwrap();
        assert_eq!(next["command"]["engine"], "tvEngine");
        assert_eq!(next["command"]["source_slot"], 2);
    }

    #[test]
    fn disabling_channel_navigation_keeps_flat_channels_and_original_sources_available() {
        let runtime = Runtime::new(Core::open(":memory:").unwrap());
        runtime.request(import(1, "one")).unwrap();
        let reply = runtime
            .request(Request::ChannelNavigation {
                enabled: Some(false),
                legacy_enabled: None,
            })
            .unwrap();
        assert_eq!(reply["directory"], json!([]));
        assert_eq!(reply["channel_navigation_enabled"], false);
        let id = reply["channels"][0]["id"].as_str().unwrap().to_owned();
        let original = runtime.request(Request::OriginalChannelDirectory).unwrap();
        assert_eq!(original["directory"][0]["mode"], "RAW");
        assert_eq!(
            runtime.request(Request::Select { id, now: 1 }).unwrap()["command"]["kind"],
            "start"
        );
    }

    #[test]
    fn caption_delay_restarts_the_playing_route_without_new_history() {
        let runtime = Runtime::new(Core::open(":memory:").unwrap());
        runtime.request(import(1, "one")).unwrap();
        let snapshot = runtime.request(import(2, "two")).unwrap();
        let id = snapshot["channels"][0]["id"].as_str().unwrap();
        let first = runtime
            .request(Request::SelectSource {
                id: id.into(),
                source: Some(2),
                now: 0,
            })
            .unwrap();
        let media = |attempt, event, now| {
            runtime
                .request(Request::Media {
                    failure_code: None,
                    attempt,
                    event,
                    now,
                })
                .unwrap()
        };
        assert!(media(1, Event::RestartForCaptionDelay, 1)["command"].is_null());
        assert_eq!(media(1, Event::Output, 2)["history"]["last_channel"], id);
        assert_eq!(
            media(1, Event::RestartForCaptionDelay, 3)["command"]["kind"],
            "release"
        );
        assert!(media(1, Event::Output, 4)["command"].is_null());
        let resumed = media(1, Event::Released, 5);
        assert_eq!(resumed["command"]["address"], first["command"]["address"]);
        assert_eq!(resumed["command"]["engine"], "tvEngine");
        assert_eq!(resumed["command"]["continuing"], true);
        assert!(media(1, Event::RestartForCaptionDelay, 6)["command"].is_null());
        media(2, Event::DelayedStartup, 7);
        assert!(media(2, Event::Tick, 13_000)["command"].is_null());
        let new_output = media(2, Event::Output, 14_000);
        assert_eq!(new_output["command"]["kind"], "playing");
        assert!(new_output.get("history").is_none());
        let sources = runtime
            .request(Request::ChannelSources { id: id.into() })
            .unwrap();
        assert_eq!(sources["channel_source_details"]["pinned_slot"], 2);
    }

    #[test]
    fn caption_delay_can_be_cancelled_before_first_output() {
        let runtime = Runtime::new(Core::open(":memory:").unwrap());
        let snapshot = runtime.request(import(1, "one")).unwrap();
        let id = snapshot["channels"][0]["id"].as_str().unwrap();
        let first = runtime
            .request(Request::SelectSource {
                id: id.into(),
                source: Some(1),
                now: 0,
            })
            .unwrap();
        let attempt = first["command"]["attempt"].as_u64().unwrap();
        let media = |event, now| {
            runtime
                .request(Request::Media {
                    failure_code: None,
                    attempt,
                    event,
                    now,
                })
                .unwrap()
        };

        assert!(media(Event::RestartForCaptionDelay, 1)["command"].is_null());
        media(Event::DelayedStartup, 2);
        let release = media(Event::RestartForCaptionDelay, 3);
        assert_eq!(release["command"]["kind"], "release");
        assert_eq!(release["command"]["reason"], "captionDelay");
        assert!(media(Event::RestartForCaptionDelay, 4)["command"].is_null());
        let resumed = media(Event::Released, 5);
        assert_eq!(resumed["command"]["address"], first["command"]["address"]);
        assert_eq!(resumed["command"]["engine"], "tvEngine");
    }

    #[test]
    fn caption_start_without_media_output_times_out_as_playback_failure() {
        let runtime = Runtime::new(Core::open(":memory:").unwrap());
        let snapshot = runtime.request(import(1, "one")).unwrap();
        let id = snapshot["channels"][0]["id"].as_str().unwrap().to_owned();
        let first = runtime.request(Request::Select { id, now: 0 }).unwrap();
        let attempt = first["command"]["attempt"].as_u64().unwrap();
        let media = |event, now| {
            runtime
                .request(Request::Media {
                    failure_code: None,
                    attempt,
                    event,
                    now,
                })
                .unwrap()
        };
        media(Event::CaptionStartup, 1);
        assert!(media(Event::Tick, 33_000)["command"].is_null());
        media(Event::SourceStarted, 40_000);
        assert!(media(Event::Tick, 71_999)["command"].is_null());
        assert_eq!(media(Event::Tick, 72_000)["command"]["kind"], "release");
        let end = media(Event::Released, 72_001);
        assert_eq!(end["command"]["kind"], "end");
        assert_eq!(end["command"]["failure"], "playback_fail_startup");
    }

    #[test]
    fn caption_start_release_accepts_output_from_the_same_attempt() {
        let runtime = Runtime::new(Core::open(":memory:").unwrap());
        let snapshot = runtime.request(import(1, "one")).unwrap();
        let id = snapshot["channels"][0]["id"].as_str().unwrap().to_owned();
        let start = runtime.request(Request::Select { id, now: 0 }).unwrap();
        let attempt = start["command"]["attempt"].as_u64().unwrap();
        let media = |event, now| {
            runtime
                .request(Request::Media {
                    failure_code: None,
                    attempt,
                    event,
                    now,
                })
                .unwrap()
        };
        media(Event::CaptionStartup, 1);
        media(Event::DelayedStartup, 2);
        media(Event::SourceStarted, 3);
        assert!(media(Event::Tick, 8_003)["command"].is_null());
        assert_eq!(media(Event::Output, 8_004)["command"]["kind"], "playing");
        assert!(media(Event::Tick, 9_000)["command"].is_null());
    }

    #[test]
    fn subtitles_ffi_can_present_while_catalog_is_busy() {
        let runtime = Runtime::new(Core::open(":memory:").unwrap());
        let snapshot = runtime.request(import(1, "one")).unwrap();
        let id = snapshot["channels"][0]["id"].as_str().unwrap().to_owned();
        let play = runtime.request(Request::Select { id, now: 0 }).unwrap();
        let binding = json!({
            "attempt":play["command"]["attempt"], "session":1, "source_revision":1,
            "epoch":1, "track":1, "generation":1
        });
        let guard = runtime.business.lock().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let handle = &runtime;
            scope.spawn(move || {
                for mut event in [
                    json!({"action":"bind"}),
                    json!({"action":"cue","stage":"track","id":1,"revision":1,
                        "start_us":0,"end_us":500_000,"language":"zh","text":"开球。"}),
                    json!({"action":"clock","sequence":1,"position_us":0,"running":true}),
                ] {
                    event["binding"] = binding.clone();
                    let req = CString::new(json!({"kind":"subtitles","input":event}).to_string())
                        .unwrap();
                    let reply: Value = unsafe {
                        let ptr = iptv_request(std::ptr::from_ref(handle).cast_mut(), req.as_ptr());
                        let result = serde_json::from_slice(CStr::from_ptr(ptr).to_bytes());
                        iptv_free_reply(ptr);
                        result.unwrap()
                    };
                    assert!(reply.get("error").is_none());
                    if reply["status"] == "clock" {
                        tx.send(reply).unwrap();
                    }
                }
            });
            let result = rx.recv_timeout(Duration::from_secs(2));
            drop(guard);
            let result = result.expect("subtitle request blocked by catalog");
            assert_eq!(result["visible"]["body"], "开球。");
            assert_eq!(result["next_us"], 500_000);
        });
    }

    #[test]
    fn startup_keeps_shared_routes_when_no_labels_change() {
        let runtime = Runtime::new(Core::open(":memory:").unwrap());
        runtime.request(import(1, "one")).unwrap();
        let initial = runtime.routes.lock().unwrap().channels.clone();
        runtime
            .request(Request::Startup {
                language: Some("de".into()),
                show_adult: false,
            })
            .unwrap();
        let core = runtime.business.lock().unwrap();
        assert_eq!(core.display.language.as_deref(), Some("de"));
        assert!(Arc::ptr_eq(&initial, &core.channels));
    }

    #[test]
    fn serializing_snapshot_directly_keeps_pending_playback_history() {
        let runtime = Runtime::new(Core::open(":memory:").unwrap());
        runtime.request(import(1, "one")).unwrap();
        let expected = runtime.request(Request::Snapshot).unwrap();
        let first: Value = serde_json::from_slice(&runtime.snapshot_bytes(false).unwrap()).unwrap();
        assert_eq!(first, expected);

        let mut routes = runtime.routes.lock().unwrap();
        let channel = &routes.channels[0];
        let id = channel.id.clone();
        routes.deferred = Some(channel.anchors[0].clone());
        drop(routes);

        let reply: Value = serde_json::from_slice(&runtime.snapshot_bytes(false).unwrap()).unwrap();
        assert_eq!(reply["history"]["last_channel"], id.as_str());
        assert_eq!(reply["personal"]["last_channel"], id.as_str());
        assert_eq!(reply["channels"], first["channels"]);
    }

    #[test]
    fn compact_snapshot_keeps_directory_positions_and_playback_identity() {
        let runtime = Runtime::new(Core::open(":memory:").unwrap());
        runtime.request(import(1, "first")).unwrap();
        let full = runtime.request(import(2, "second")).unwrap();
        let compact: Value =
            serde_json::from_slice(&runtime.snapshot_bytes(true).unwrap()).unwrap();
        for key in ["directory", "catalog_version", "personal"] {
            assert_eq!(compact[key], full[key]);
        }
        for key in ["channels", "raw_channels"] {
            let original = full[key].as_array().unwrap();
            let packed = compact[key].as_array().unwrap();
            assert_eq!(packed.len(), original.len());
            for (row, tuple) in original.iter().zip(packed) {
                for (i, field) in [
                    "id",
                    "name",
                    "adult",
                    "canonical_id",
                    "category",
                    "folder",
                    "folder_region",
                ]
                .iter()
                .enumerate()
                {
                    assert_eq!(&tuple[i], &row[*field]);
                }
            }
        }
    }

    #[test]
    fn native_media_tick_keeps_the_existing_watchdog_boundaries() {
        let start = |confirmed: bool| {
            let runtime = Runtime::new(Core::open(":memory:").unwrap());
            let snapshot = runtime.request(import(1, "live")).unwrap();
            let id = snapshot["channels"][0]["id"].as_str().unwrap().into();
            runtime.request(Request::Select { id, now: 1 }).unwrap();
            if confirmed {
                runtime
                    .request(Request::Media {
                        failure_code: None,
                        attempt: 1,
                        event: MediaEvent::Output,
                        now: 2,
                    })
                    .unwrap();
            }
            runtime
        };
        for (confirmed, deadline) in [(false, 12_001), (true, 10_002)] {
            let native = start(confirmed);
            let legacy = start(confirmed);
            let tick = |now| Request::Media {
                failure_code: None,
                attempt: 1,
                event: MediaEvent::Tick,
                now,
            };
            assert!(native.media_tick(1, deadline - 1).unwrap().is_none());
            assert!(legacy.request(tick(deadline - 1)).unwrap()["command"].is_null());
            let expected = legacy.request(tick(deadline)).unwrap();
            assert_eq!(expected["command"]["kind"], "release");
            assert_eq!(native.media_tick(1, deadline).unwrap(), Some(expected));
        }
    }

    #[test]
    fn cold_resume_uses_one_channel_then_publishes_the_full_catalog() {
        let file =
            std::env::temp_dir().join(format!("iptv-resume-index-{}.sqlite", std::process::id()));
        let path = file.to_str().unwrap();
        let runtime = Runtime::new(Core::open(path).unwrap());
        let snapshot = runtime.request(import(1, "original")).unwrap();
        let id = snapshot["channels"][0]["id"].as_str().unwrap().to_owned();
        runtime
            .request(Request::DefaultPlaybackEngine {
                engine: Some(playback::Engine::System),
            })
            .unwrap();
        let first = runtime
            .request(Request::Select {
                id: id.clone(),
                now: 1,
            })
            .unwrap();
        assert_eq!(first["command"]["engine"], "system");
        runtime
            .request(Request::Media {
                failure_code: None,
                attempt: 1,
                event: MediaEvent::Output,
                now: 2,
            })
            .unwrap();
        runtime.request(Request::FlushRecentRoutes).unwrap();
        drop(runtime);

        let open = || Core::open_with_display(path, display::Display::default(), true).unwrap();
        let runtime = Runtime::new(open());
        assert!(runtime.resume_only.load(Ordering::Acquire));
        assert_eq!(runtime.routes.lock().unwrap().channels.len(), 1);
        let reply = runtime
            .request(Request::Startup {
                language: None,
                show_adult: false,
            })
            .unwrap();
        assert_eq!(reply["resume_channel"]["id"], id.as_str());
        runtime
            .request(Request::DefaultPlaybackEngine {
                engine: Some(playback::Engine::TvEngine),
            })
            .unwrap();
        let selected = runtime
            .request(Request::Select {
                id: id.clone(),
                now: 3,
            })
            .unwrap();
        assert_eq!(selected["command"]["engine"], "system");
        assert!(
            selected["command"]["address"]
                .as_str()
                .unwrap()
                .contains("/original/")
        );
        assert!(runtime.resume_only.load(Ordering::Acquire));
        let full: Value = serde_json::from_slice(&runtime.snapshot_bytes(false).unwrap()).unwrap();
        assert_eq!(full["channels"], snapshot["channels"]);
        assert!(!runtime.resume_only.load(Ordering::Acquire));
        let binding = runtime
            .request(Request::PlaybackBinding { original: false })
            .unwrap();
        assert_eq!(binding["playback_binding"]["id"], id.as_str());
        drop(runtime);

        let runtime = Runtime::new(open());
        assert!(runtime.resume_only.load(Ordering::Acquire));
        // A second handle changing a source between bootstrap and select must not use the old route.
        let writer = Catalog::open(path).unwrap();
        writer
            .0
            .execute(
                "UPDATE entries SET address=replace(address,'/original/','/updated/')",
                [],
            )
            .unwrap();
        drop(writer);
        runtime
            .request(Request::DefaultPlaybackEngine {
                engine: Some(playback::Engine::TvEngine),
            })
            .unwrap();
        let selected = runtime.request(Request::Select { id, now: 4 }).unwrap();
        assert_eq!(selected["command"]["engine"], "system");
        assert!(
            selected["command"]["address"]
                .as_str()
                .unwrap()
                .contains("/updated/")
        );
        assert!(!runtime.resume_only.load(Ordering::Acquire));
        drop(runtime);
        assert!(!open().resume_only);
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn stop_during_publication_reopens_with_latest_routes_and_only_confirmed_history() {
        let file = std::env::temp_dir().join(format!("iptv-exit-{}.sqlite", std::process::id()));
        let path = file.to_str().unwrap();
        let runtime = Runtime::new(Core::open(path).unwrap());
        let snapshot = runtime.request(import(1, "before")).unwrap();
        let select = |index: usize, now| Request::Select {
            id: snapshot["channels"][index]["id"].as_str().unwrap().into(),
            now,
        };
        runtime.request(select(0, 1)).unwrap();
        let mut writer = runtime.business.lock().unwrap();
        let publication = writer.request(import(1, "after")).unwrap();
        runtime
            .request(Request::Media {
                failure_code: None,
                attempt: 1,
                event: MediaEvent::Output,
                now: 2,
            })
            .unwrap();
        runtime.request(Request::Stop { now: 3 }).unwrap();
        runtime.finish(writer, Ok(publication), false).unwrap();
        drop(runtime);

        let reopened = Runtime::new(Core::open(path).unwrap());
        let attempt = reopened.request(select(1, 4)).unwrap();
        assert!(
            attempt["command"]["address"]
                .as_str()
                .unwrap()
                .contains("/after/")
        );
        // Termination before output must not replace the successful channel.
        drop(reopened);
        let restarted = Runtime::new(Core::open(path).unwrap());
        let saved = restarted.request(Request::Snapshot).unwrap();
        assert_eq!(
            saved["personal"]["last_channel"],
            snapshot["channels"][0]["id"]
        );
        drop(restarted);
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn publication_revokes_before_a_late_frame_can_write_history() {
        let runtime = Runtime::new(Core::open(":memory:").unwrap());
        let snapshot = runtime.request(import(1, "one")).unwrap();
        let id = snapshot["channels"][0]["id"].as_str().unwrap().to_owned();
        runtime.request(Request::Select { id, now: 1 }).unwrap();
        let mut replacement = import(1, "other");
        if let Request::Import { namespace, .. } = &mut replacement {
            *namespace = "another".into();
        }
        runtime.request(replacement).unwrap();
        let frame = runtime
            .request(Request::Media {
                failure_code: None,
                attempt: 1,
                event: MediaEvent::Output,
                now: 2,
            })
            .unwrap();
        assert_eq!(frame["command"]["kind"], "release");
        assert!(frame.get("history").is_none());
        let ended = runtime
            .request(Request::Media {
                failure_code: None,
                attempt: 1,
                event: MediaEvent::Released,
                now: 3,
            })
            .unwrap();
        assert_eq!(ended["command"]["reason"], "revoked");
    }

    #[test]
    fn busy_catalog_does_not_block_ffi_playback_or_publish_partial_routes() {
        let runtime = Runtime::new(Core::open(":memory:").unwrap());
        runtime.request(import(1, "one")).unwrap();
        let snapshot = runtime.request(import(2, "two")).unwrap();
        let a = snapshot["channels"][0]["id"].clone();
        let b = snapshot["channels"][1]["id"].clone();
        let mut core = runtime.business.lock().unwrap();
        assert!(Arc::ptr_eq(
            &runtime.routes.lock().unwrap().channels,
            &core.channels
        ));
        let unpublished = core.request(import(1, "new")).unwrap();
        let (tx, rx) = mpsc::channel();
        let expected = b.clone();
        std::thread::scope(|scope| {
            let handle = &runtime;
            scope.spawn(move || {
                let send = |input: Value| {
                    let req = CString::new(input.to_string()).unwrap();
                    unsafe {
                        let ptr = iptv_request(std::ptr::from_ref(handle).cast_mut(), req.as_ptr());
                        let reply: Value =
                            serde_json::from_slice(CStr::from_ptr(ptr).to_bytes()).unwrap();
                        iptv_free_reply(ptr);
                        assert!(reply.get("error").is_none());
                        reply
                    }
                };
                let media = |id, event: &str, now| {
                    send(json!({"kind":"media","attempt":id,"event":event,"now":now}))
                };
                assert_eq!(
                    send(json!({"kind":"channelSources","id":a}))["channel_sources"],
                    json!([1, 2])
                );
                let first = send(json!({"kind":"select","id":a,"now":0}));
                assert!(first["command"]["address"]
                    .as_str()
                    .unwrap()
                    .contains("/one/"));
                assert_eq!(media(1, "output", 1)["history"]["last_channel"], a);
                assert_eq!(media(1, "failure", 2)["command"]["kind"], "release");
                let fallback = media(1, "released", 3);
                assert_eq!(fallback["command"]["engine"], "system");
                assert_eq!(fallback["command"]["source_slot"], 1);
                assert!(media(1, "output", 4)["command"].is_null());
                assert_eq!(media(2, "failure", 5)["command"]["kind"], "release");
                assert_eq!(media(2, "released", 6)["command"]["source_slot"], 2);
                assert_eq!(
                    send(json!({"kind":"selectSource","id":b,"source":2,"now":7}))["command"]
                        ["kind"],
                    "release"
                );
                assert_eq!(media(3, "released", 8)["command"]["source_slot"], 2);
                assert_eq!(media(4, "output", 9)["history"]["last_channel"], b);
                assert_eq!(
                    send(json!({"kind":"stop","now":10}))["command"]["kind"],
                    "release"
                );
                assert_eq!(media(4, "released", 11)["command"]["reason"], "stopped");
                tx.send(()).unwrap();
            });
            let finished = rx.recv_timeout(Duration::from_secs(2));
            let result = runtime.finish(core, Ok(unpublished), false).unwrap();
            finished.expect("playback waited for catalog publication");
            assert_eq!(result["personal"]["last_channel"], expected);
        });
        assert_eq!(
            runtime.request(Request::Snapshot).unwrap()["personal"]["last_channel"],
            expected
        );
        let pinned = runtime
            .request(Request::ChannelSources {
                id: expected.as_str().unwrap().into(),
            })
            .unwrap();
        assert_eq!(pinned["channel_source_details"]["pinned_slot"], 2);
        let next = runtime
            .request(Request::SelectSource {
                id: expected.as_str().unwrap().into(),
                source: Some(1),
                now: 12,
            })
            .unwrap();
        assert!(
            next["command"]["address"]
                .as_str()
                .unwrap()
                .contains("/new/")
        );
        assert_eq!(
            runtime
                .request(Request::RestoreBackup { token: 0 })
                .unwrap_err(),
            "backupBusy"
        );
    }

    #[test]
    fn failed_restore_reopens_control_and_failed_background_work_drains_history() {
        let runtime = Runtime::new(Core::open(":memory:").unwrap());
        let snapshot = runtime.request(import(1, "one")).unwrap();
        assert_eq!(
            runtime
                .request(Request::RestoreBackup { token: 0 })
                .unwrap_err(),
            "staleBackup"
        );
        let id = snapshot["channels"][0]["id"].as_str().unwrap();
        runtime
            .request(Request::Select {
                id: id.into(),
                now: 1,
            })
            .unwrap();
        let core = runtime.business.lock().unwrap();
        let output = runtime
            .request(Request::Media {
                failure_code: None,
                attempt: 1,
                event: Event::Output,
                now: 2,
            })
            .unwrap();
        assert_eq!(output["command"]["kind"], "playing");
        assert_eq!(
            runtime
                .finish(core, Err("invalidPlaylist"), false)
                .unwrap_err(),
            "invalidPlaylist"
        );
        assert_eq!(
            runtime.request(Request::Snapshot).unwrap()["personal"]["last_channel"],
            id
        );
    }
}
