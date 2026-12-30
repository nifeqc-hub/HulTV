mod backup;
mod builtin;
#[path = "channels/catalog.rs"]
mod catalog;
#[path = "channels/actions.rs"]
mod channel_actions;
#[path = "channels/collections.rs"]
mod channel_collections;
#[path = "channels/directory.rs"]
mod directory;
#[path = "programmes/discovery.rs"]
mod discovery;
#[path = "channels/display.rs"]
mod display;
mod fingerprint;
mod guide;
#[path = "guide/actions.rs"]
mod guide_actions;
#[path = "guide/policy.rs"]
mod guide_policy;
mod language_tags;
mod lookup;
mod normalization;
#[path = "channels/personal.rs"]
mod personal;
mod playback;
mod runtime;
use runtime::Runtime;
use std::sync::{Arc, Mutex};
#[path = "programmes/fixtures.rs"]
mod fixtures;
#[path = "programmes/actions.rs"]
mod programme_actions;
#[path = "programmes/programme_frequency.rs"]
mod programme_frequency;
#[path = "programmes/programme_library.rs"]
mod programme_library;
#[path = "programmes/programme_preferences.rs"]
mod programme_preferences;
#[path = "programmes/programme_rules.rs"]
mod programme_rules;
#[path = "programmes/programmes.rs"]
mod programmes;
#[path = "programmes/quick.rs"]
mod quick;
#[path = "rules/rule_feeds.rs"]
mod rule_feeds;
#[path = "rules/rules.rs"]
mod rules;
#[path = "sources/actions.rs"]
mod source_actions;
mod sources;
mod speech_models;
mod subtitles;
mod transfer;
mod translation;
mod update;
#[path = "guide/xmltv.rs"]
mod xmltv;

use catalog::{Catalog, Channel};
use playback::{Command, Event, Playback};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    ffi::{CStr, CString, c_char},
};

pub struct Core {
    receiver: Option<transfer::Receiver>,
    display: display::Display,
    catalog: Catalog,
    channel_rules: rules::RuleIndex,
    resume_only: bool,
    projection_data_version: Option<i64>,
    channels: Arc<Vec<Channel>>,
    raw_channels: Arc<Vec<catalog::RawChannel>>,
    playback: Arc<Mutex<Playback>>,
    catalog_version: u64,
    next_preview: u64,
    restore: Option<backup::Preview>,
    preview: Option<(u64, u64, rules::Bundle)>,
    channel_search: Option<(u64, lookup::Index)>,
    guide_path: String,
    guide: Option<guide::GuideStore>,
    guide_page: Option<GuidePage>,
    curated_schedule: Option<quick::Schedule>,
    next_guide_page: u64,
    programme_version: u64,
    matching_version: u64,
    editorial: Option<programme_preferences::Editorial>,
    programme_rule_preview: Option<(u64, u64, programme_rules::Bundle)>,
    next_correction: u64,
    correction: Option<CorrectionContext>,
}

struct GuidePage {
    curated: bool,
    last_start: Option<i64>,
    bounds: (i64, i64),
    token: u64,
    guide_version: u64,
    catalog_version: u64,
    programme_version: u64,
    matching_version: u64,
    programmes: Vec<programmes::Programme>,
    discovery: discovery::Discovery,
    favourite_channels: std::collections::HashMap<String, usize>,
    failed_lines: playback::FailedLines,
    route_catalog: Arc<Vec<Channel>>,
}

struct CorrectionContext {
    token: u64,
    versions: (u64, u64, u64),
    subject: programme_preferences::Subject,
    title: String,
    channel: String,
    source: String,
    current: Option<std::sync::Arc<programme_preferences::Recognition>>,
    start: i64,
    stop: Option<i64>,
    live: bool,
    channel_targets: BTreeSet<String>,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase")]
enum ProgrammeCorrection {
    Assign { target: String },
    Automatic,
    Feature { category: String },
    RemoveFeatured,
    Category { value: Option<String> },
}

#[path = "programmes/resources.rs"]
mod programme_resources;
mod requests;
#[cfg(feature = "authoring")]
pub use programme_rules::verify_examples;
#[cfg(test)]
use requests::{MediaEvent, Request};

#[derive(serde::Serialize)]
struct CatalogSnapshot<'a> {
    catalog_version: u64,
    directory: Vec<directory::Region<'a>>,
    channels: SnapshotRows<'a, Channel>,
    raw_channels: SnapshotRows<'a, catalog::RawChannel>,
    sources: Vec<catalog::Source>,
    channel_navigation_enabled: bool,
    builtin_channel_rules: rules::BuiltinChannelRules,
    has_classified_channels: bool,
    packs: &'a [rules::PackSummary],
    personal: personal::PersonalDirectory<'a>,
    programme_rules_settings: Value,
    default_user_agent: &'static str,
}

enum SnapshotRows<'a, T> {
    Full(&'a [T]),
    Compact(&'a [T], for<'row> fn(&'row T) -> catalog::ChannelView<'row>),
}

impl<T: serde::Serialize> serde::Serialize for SnapshotRows<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        match self {
            Self::Full(rows) => serde::Serialize::serialize(rows, serializer),
            Self::Compact(rows, view) => {
                let mut seq = serializer.serialize_seq(Some(rows.len()))?;
                for row in *rows {
                    seq.serialize_element(&view(row).compact())?;
                }
                seq.end()
            }
        }
    }
}

impl Core {
    #[cfg(test)]
    fn open(path: &str) -> rusqlite::Result<Self> {
        Self::open_with_display(path, display::Display::default(), false)
    }

    fn open_with_display(
        path: &str,
        display: display::Display,
        allow_resume: bool,
    ) -> rusqlite::Result<Self> {
        let catalog = Catalog::open(path)?;
        let projection_data_version = catalog.data_version().ok();
        let resume = if allow_resume {
            catalog.startup_resume(&display).ok().flatten()
        } else {
            None
        };
        let resume_only = resume.is_some();
        let (channel_rules, (channels, raw_channels)) = if let Some(projection) = resume {
            (rules::RuleIndex::compile(Vec::new()), projection)
        } else {
            Self::read_projection(&catalog, &display)?
        };
        let mut playback = Playback::default();
        if let Ok(pinned) = catalog.load_pinned_sources() {
            playback.load_pinned_sources(pinned);
        }
        if let Ok(engines) = catalog.load_pinned_engines() {
            playback.load_pinned_engines(engines);
        }
        if let Ok(engines) = catalog.load_last_engines() {
            playback.last_engines = engines;
        }
        if let Ok(samples) = catalog.load_route_samples() {
            playback.load_route_samples(samples);
        }
        Ok(Self {
            receiver: None,
            catalog,
            channel_rules,
            resume_only,
            projection_data_version,
            display,
            channels: channels.into(),
            raw_channels: raw_channels.into(),
            playback: Arc::new(Mutex::new(playback)),
            catalog_version: 0,
            next_preview: 0,
            restore: None,
            preview: None,
            channel_search: None,
            guide_path: guide::database_path(path),
            guide: None,
            guide_page: None,
            curated_schedule: None,
            next_guide_page: 0,
            editorial: None,
            programme_version: 0,
            matching_version: 0,
            next_correction: 0,
            programme_rule_preview: None,
            correction: None,
        })
    }

    fn read_projection(
        catalog: &Catalog,
        display: &display::Display,
    ) -> rusqlite::Result<(rules::RuleIndex, catalog::Projection)> {
        let tx = catalog.0.unchecked_transaction()?;
        let index = rules::RuleIndex::compile(catalog.rule_packs()?);
        let projection = catalog.project(&index, display)?;
        tx.commit()?;
        Ok((index, projection))
    }

    fn complete_catalog(&mut self) -> Result<(), &'static str> {
        if !self.resume_only {
            return Ok(());
        }
        let data_version = self.catalog.data_version().ok();
        let (rules, (channels, raw)) =
            Self::read_projection(&self.catalog, &self.display).map_err(storage_error)?;
        self.channel_rules = rules;
        self.channels = channels.into();
        self.raw_channels = raw.into();
        self.projection_data_version = data_version;
        self.resume_only = false;
        Ok(())
    }

    fn snapshot(&self) -> Result<Value, &'static str> {
        self.snapshot_for(
            &self.channels,
            &self.raw_channels,
            &self.channel_rules,
            self.catalog_version,
        )
    }

    fn snapshot_for(
        &self,
        channels: &[Channel],
        raw: &[catalog::RawChannel],
        index: &rules::RuleIndex,
        version: u64,
    ) -> Result<Value, &'static str> {
        serde_json::to_value(self.snapshot_fields(channels, raw, index, version, false)?)
            .map_err(|_| "internalError")
    }

    fn snapshot_fields<'a>(
        &self,
        channels: &'a [Channel],
        raw: &'a [catalog::RawChannel],
        index: &'a rules::RuleIndex,
        version: u64,
        compact: bool,
    ) -> Result<CatalogSnapshot<'a>, &'static str> {
        let sources = self.catalog.sources().map_err(storage_error)?;
        let navigation_enabled = self
            .catalog
            .feature_preference("channel_navigation_enabled", true)?;
        let personal = self.catalog.personal(channels).map_err(storage_error)?;
        let directory = if navigation_enabled {
            let nav_overrides = self.catalog.load_nav_layout_overrides();
            let hidden_channels = self.catalog.load_hidden_by_pack("hidden_channels_by_pack");
            directory::project_with_layout(channels, raw, &nav_overrides, &hidden_channels)
        } else {
            Vec::new()
        };
        Ok(CatalogSnapshot {
            catalog_version: version,
            directory,
            channels: if compact {
                SnapshotRows::Compact(channels, Channel::view)
            } else {
                SnapshotRows::Full(channels)
            },
            raw_channels: if compact {
                SnapshotRows::Compact(raw, catalog::RawChannel::view)
            } else {
                SnapshotRows::Full(raw)
            },
            sources,
            channel_navigation_enabled: navigation_enabled,
            builtin_channel_rules: self
                .catalog
                .builtin_channel_rules()
                .map_err(storage_error)?,
            has_classified_channels: channels
                .iter()
                .any(|channel| channel.rule_priority.is_some()),
            packs: &index.summaries,
            personal,
            programme_rules_settings: self.programme_rules_settings()?,
            default_user_agent: sources::DEFAULT_USER_AGENT,
        })
    }

    fn programme_rules_settings(&self) -> Result<Value, &'static str> {
        let mut settings = self.catalog.programme_rules_settings()?;
        settings["revision"] = json!(self.programme_version);
        Ok(settings)
    }

    #[cfg(test)]
    fn publish(&mut self) -> Result<Value, &'static str> {
        self.update_catalog(false, false, |_, _| Ok(()))
    }

    // Prepare the projection and requested reply before committing. Until commit
    // succeeds the database and the published routes both retain their old version.
    fn update_catalog(
        &mut self,
        rules_changed: bool,
        summary: bool,
        write: impl FnOnce(&Catalog, &rusqlite::Transaction<'_>) -> Result<(), &'static str>,
    ) -> Result<Value, &'static str> {
        let data_version = self.catalog.data_version().ok();
        let tx = self
            .catalog
            .0
            .unchecked_transaction()
            .map_err(storage_error)?;
        write(&self.catalog, &tx)?;
        let next = if rules_changed || self.projection_data_version != data_version {
            Some(rules::RuleIndex::compile(
                self.catalog.rule_packs().map_err(storage_error)?,
            ))
        } else {
            None
        };
        let index = next.as_ref().unwrap_or(&self.channel_rules);
        let (channels, raw) = self
            .catalog
            .project(index, &self.display)
            .map_err(storage_error)?;
        let reply = self.catalog_reply(&channels, &raw, index, summary)?;
        tx.commit().map_err(storage_error)?;
        if let Some(index) = next {
            self.channel_rules = index;
        }
        self.publish_catalog((channels, raw));
        self.projection_data_version = data_version;
        self.preview = None;
        Ok(reply)
    }

    fn publish_catalog(&mut self, (channels, raw): catalog::Projection) {
        self.channels = channels.into();
        self.raw_channels = raw.into();
        self.advance_catalog_version();
    }

    fn advance_catalog_version(&mut self) {
        self.catalog_version += 1;
        self.guide_page = None;
        self.correction = None;
    }

    fn catalog_reply(
        &self,
        channels: &[Channel],
        raw: &[catalog::RawChannel],
        index: &rules::RuleIndex,
        summary: bool,
    ) -> Result<Value, &'static str> {
        let version = self.catalog_version + 1;
        if summary {
            Ok(json!({"catalog_changed":true,"catalog_version":version}))
        } else {
            self.snapshot_for(channels, raw, index, version)
        }
    }

    fn personal(&self) -> Result<Value, &'static str> {
        Ok(json!({ "personal": self.catalog.personal(&self.channels).map_err(storage_error)? }))
    }

    fn open_guide(&mut self) -> Result<(), &'static str> {
        if self.guide.is_none() {
            self.guide = Some(guide::GuideStore::open(&self.guide_path)?);
        }
        Ok(())
    }

    fn select(
        &mut self,
        id: &str,
        now: u64,
        source: Option<u32>,
    ) -> Result<Option<Command>, &'static str> {
        let channel = catalog::lookup(&self.channels, &self.raw_channels, id)?;
        self.playback
            .lock()
            .map_err(|_| "internalError")?
            .select_channel(channel, source, now)
    }

    fn open_editorial(&mut self) -> Result<(), &'static str> {
        if self.editorial.is_none() {
            self.editorial = Some(programme_preferences::Editorial::read(&self.catalog)?);
        }
        Ok(())
    }

    fn mark_programmes_changed(&mut self) {
        self.programme_version += 1;
        self.matching_version = self.programme_version;
        self.editorial = None;
        self.correction = None;
    }

    fn programme_versions(&self) -> Result<(u64, u64, u64), &'static str> {
        Ok((
            self.guide.as_ref().ok_or("guideUnavailable")?.version()?,
            self.catalog_version,
            self.programme_version,
        ))
    }

    fn valid_page(&self, token: u64) -> Result<&GuidePage, &'static str> {
        let page = self.guide_page.as_ref().ok_or("staleProgramme")?;
        if page.token != token
            || self.programme_versions()?
                != (
                    page.guide_version,
                    page.catalog_version,
                    page.programme_version,
                )
        {
            return Err("staleProgramme");
        }
        Ok(page)
    }

    fn correction_values(&self, token: u64, text: &str) -> Result<Value, &'static str> {
        let item = self
            .correction
            .as_ref()
            .filter(|item| item.token == token)
            .ok_or("staleProgramme")?;
        if item.versions != self.programme_versions()? {
            return Err("staleProgramme");
        }
        let editorial = self.editorial.as_ref().ok_or("programmeStorage")?;
        let options = editorial.options(&item.title, &item.channel_targets, text);
        Ok(json!({ "programme_correction": {
            "token": item.token, "title": item.title, "channel": item.channel, "source": item.source,
            "current": item.current, "has_manual": editorial.has_manual(&item.subject),
            "options": options, "categories": editorial.category_names()
        } }))
    }
}

fn storage_error(_: rusqlite::Error) -> &'static str {
    "catalogUnavailable"
}

/// # Safety
/// `path` is a valid NUL-terminated UTF-8 string for the duration of the call, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn iptv_open(path: *const c_char) -> *mut Runtime {
    unsafe { iptv_open_display(path, std::ptr::null(), false, false) }
}

/// # Safety
/// Keep `path` and a non-null `language` valid NUL-terminated strings until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn iptv_open_display(
    path: *const c_char,
    language: *const c_char,
    show_adult: bool,
    allow_resume: bool,
) -> *mut Runtime {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let language = if language.is_null() {
            None
        } else {
            let Ok(tag) = unsafe { CStr::from_ptr(language) }.to_str() else {
                return std::ptr::null_mut();
            };
            if !display::supported(tag) {
                return std::ptr::null_mut();
            }
            Some(tag.to_owned())
        };
        unsafe { CStr::from_ptr(path) }
            .to_str()
            .ok()
            .and_then(|path| {
                Core::open_with_display(
                    path,
                    display::Display {
                        language,
                        show_adult,
                    },
                    allow_resume,
                )
                .ok()
            })
            .map(Runtime::new)
            .map(Box::new)
            .map_or(std::ptr::null_mut(), Box::into_raw)
    }))
    .unwrap_or(std::ptr::null_mut())
}

fn reply_cstring(response: Value) -> *mut c_char {
    CString::new(response.to_string())
        .expect("JSON escapes NUL bytes")
        .into_raw()
}

/// # Safety
/// Keep the handle alive until return. A null response means no command;
/// a non-null response must be freed with `iptv_free_reply`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn iptv_media_tick(
    core: *mut Runtime,
    attempt: u64,
    now: u64,
) -> *mut c_char {
    if core.is_null() {
        return reply_cstring(json!({"error":"invalidRequest"}));
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        unsafe { &*core }.media_tick(attempt, now)
    }))
    .unwrap_or(Err("internalError"));
    match result {
        Ok(Some(reply)) => reply_cstring(reply),
        Ok(None) => std::ptr::null_mut(),
        Err(error) => reply_cstring(json!({"error":error})),
    }
}

/// # Safety
/// Concurrent requests are allowed. Keep the handle and C string live until return.
/// The returned string must be released with `iptv_free_reply`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn iptv_request(core: *mut Runtime, request: *const c_char) -> *mut c_char {
    if core.is_null() || request.is_null() {
        return reply_cstring(json!({ "error": "invalidRequest" }));
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let request = serde_json::from_slice(unsafe { CStr::from_ptr(request) }.to_bytes());
        let core = unsafe { &*core };
        match request {
            Ok(requests::Request::Snapshot) => core.snapshot_bytes(false),
            Ok(requests::Request::CompactSnapshot) => core.snapshot_bytes(true),
            Ok(request) => core
                .request(request)
                .map(|value| value.to_string().into_bytes()),
            Err(_) => Err("invalidRequest"),
        }
    }))
    .unwrap_or(Err("internalError"));
    match result {
        Ok(bytes) => CString::new(bytes)
            .expect("JSON escapes NUL bytes")
            .into_raw(),
        Err(error) => reply_cstring(json!({ "error": error })),
    }
}

/// # Safety
/// The strings are valid UTF-8 and the callback is valid until return. This call owns its
/// database connection and returns a string freed with `iptv_free_reply`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn iptv_import_guide(
    path: *const c_char,
    request: *const c_char,
    context: *mut std::ffi::c_void,
    cancelled: extern "C" fn(*mut std::ffi::c_void) -> bool,
) -> *mut c_char {
    if path.is_null() || request.is_null() {
        return reply_cstring(json!({ "error": "invalidRequest" }));
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|_| "invalidRequest")?;
        let request = serde_json::from_slice::<guide::ImportGuide>(
            unsafe { CStr::from_ptr(request) }.to_bytes(),
        )
        .map_err(|_| "invalidRequest")?;
        let feed = guide::GuideStore::open(&guide::database_path(path))?.publish_from(
            request,
            guide::HistorySource::Catalog(path),
            || cancelled(context),
        )?;
        Ok::<Value, &'static str>(json!({ "guide_feed": feed }))
    }))
    .unwrap_or(Err("internalError"));
    reply_cstring(result.unwrap_or_else(|error| json!({ "error": error })))
}

/// # Safety
/// `reply` was returned by `iptv_request` and has not been freed, or is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn iptv_free_reply(reply: *mut c_char) {
    if !reply.is_null() {
        drop(unsafe { CString::from_raw(reply) });
    }
}

/// # Safety
/// `core` is a live, exclusively owned handle and will not be used again, or is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn iptv_close(core: *mut Runtime) {
    if !core.is_null() {
        drop(unsafe { Box::from_raw(core) });
    }
}

#[cfg(test)]
#[path = "tests/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/guide_tests.rs"]
mod guide_tests;
