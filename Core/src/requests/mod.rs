use super::*;

mod catalog;
mod guide;
mod playback;
mod system;

fn watch_timestamp() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum Request {
    Translation {
        input: translation::Command,
    },
    SubtitleOptions {
        source: String,
    },
    Subtitles {
        input: Box<subtitles::Input>,
    },
    Update {
        input: super::update::Command,
    },
    SpeechModels {
        input: super::speech_models::Command,
    },
    Optimize {
        enabled: bool,
    },
    DefaultPlaybackEngine {
        engine: Option<super::playback::Engine>,
    },
    StartUpload {
        #[serde(default)]
        mode: transfer::Mode,
        #[serde(default)]
        language: Option<String>,
    },
    PollUpload,
    StopUpload,
    RuleFeed {
        #[serde(default)]
        summary: bool,
        now: u64,
        #[serde(default)]
        credential: String,
        #[serde(flatten)]
        op: rule_feeds::Operation,
    },
    InspectPlaylist {
        text: String,
        base: Option<String>,
    },
    Startup {
        language: Option<String>,
        show_adult: bool,
    },
    ChannelDisplay {
        known_catalog: Option<u64>,
        language: Option<String>,
        show_adult: bool,
    },
    Snapshot,
    CompactSnapshot,
    CreateBackup {
        created: u64,
        compact: bool,
    },
    PreviewBackup {
        document: String,
        missing: Vec<u32>,
    },
    CancelBackup {
        token: u64,
    },
    RestoreBackup {
        token: u64,
    },
    Import {
        slot: u32,
        name: String,
        namespace: String,
        text: String,
        base: Option<String>,
    },
    ValidateXtream {
        text: String,
    },
    Subscription {
        slot: u32,
    },
    RefreshSource {
        update: sources::SourceUpdate,
    },
    CommitSource {
        update: sources::SourceUpdate,
    },
    UnchangedSource {
        slot: u32,
        revision: u64,
        checked_at: u64,
    },
    SetSourceEnabled {
        slot: u32,
        enabled: bool,
    },
    RemoveSource {
        slot: u32,
    },
    RuleUsage {
        programme: bool,
        #[serde(default)]
        curated: bool,
        wall: i64,
    },
    RuleMembers {
        programme: bool,
        #[serde(default)]
        curated: bool,
        wall: i64,
        id: String,
        group: String,
    },
    PreviewRules {
        text: String,
    },
    InstallRules {
        token: u64,
    },
    SetRulesEnabled {
        id: String,
        enabled: bool,
    },
    RemoveRules {
        id: String,
    },
    MoveRules {
        id: String,
        up: bool,
    },
    ChannelPage {
        text: String,
        offset: usize,
        #[serde(default)]
        schedule: bool,
    },
    RefreshPlan {
        now: u64,
        #[serde(default)]
        busy: bool,
        #[serde(default)]
        browsing: bool,
    },
    Search {
        text: String,
    },
    Favorite {
        id: String,
        enabled: bool,
    },
    FavoriteBatch {
        ids: Vec<String>,
        enabled: bool,
    },
    MoveFavorite {
        id: String,
        up: bool,
    },
    CreateGroup {
        name: String,
    },
    RenameGroup {
        from: String,
        to: String,
    },
    RemoveGroup {
        name: String,
    },
    SetMember {
        name: String,
        id: String,
        enabled: bool,
    },
    GuideFeeds,
    GuideSourceList,
    UpdateGuideCoverageSnapshot {
        now: i64,
    },
    RegisterGuides {
        version: u64,
        items: Vec<(String, String)>,
    },
    GuideOwners {
        owners: Vec<(u32, String)>,
        version: Option<super::guide::OwnerVersion>,
    },
    ReuseStagedGuide {
        update: super::guide::ImportGuide,
        now: i64,
    },
    GuideReport {
        now: i64,
    },
    ManageGuide {
        id: u32,
        version: u64,
        catalog: u64,
        edit: super::guide::Change,
    },
    ChannelGuide {
        id: String,
        feed: Option<u32>,
        station: Option<String>,
        #[serde(default)]
        compact: bool,
        until: Option<i64>,
        now: i64,
    },
    GuideCoverage {
        now: i64,
    },
    FixtureChannels {
        terms: String,
    },
    PrepareCurated {
        now: i64,
    },
    ChannelNavigation {
        enabled: Option<bool>,
        legacy_enabled: Option<bool>,
    },
    RecordChannelWatch {
        id: String,
    },
    FrequentChannels,
    OriginalChannelDirectory,
    PrepareGuideWindow {
        now: i64,
        current: Option<String>,
    },
    DueGuides {
        now: i64,
    },
    PlaybackGuideDue {
        candidates: Vec<u32>,
        now: i64,
    },
    AutomaticGuide {
        id: u32,
        enabled: bool,
    },
    UnchangedGuide {
        id: u32,
        revision: u64,
        validation: super::guide::Validation,
    },
    FailedGuide {
        id: u32,
        revision: u64,
    },
    GuideAccess {
        id: u32,
    },
    GuideBinding {
        id: String,
    },
    GuideStations {
        #[serde(default)]
        offset: usize,
        text: String,
        feed: Option<u32>,
    },
    BindGuide {
        expected: Option<u64>,
        id: String,
        feed: Option<u32>,
        station: Option<String>,
    },
    ProgrammePattern {
        token: u64,
        programme: String,
        channel: String,
        source: u32,
        now: i64,
    },
    GuideCandidates {
        hints: std::collections::HashMap<String, Vec<String>>,
    },
    ProgrammeWindow {
        reference: i64,
        index: i64,
        filter: discovery::Filter,
        current: Option<String>,
    },
    GuideWindow {
        reference: Option<i64>,
        from: i64,
        until: i64,
        filter: discovery::Filter,
        current: Option<String>,
    },
    AdvanceProgrammes {
        token: u64,
        reference: i64,
        focus: Option<String>,
        filter: discovery::Filter,
        current: Option<String>,
    },
    FilterProgrammes {
        token: u64,
        filter: discovery::Filter,
    },
    LocateAiring {
        token: u64,
        anchor: discovery::AiringLocation,
    },
    ProgrammePage {
        token: u64,
        offset: usize,
    },
    CloseProgrammes {
        token: u64,
    },
    ProgrammeLibrary {
        text: String,
        offset: usize,
        #[serde(default)]
        followed_only: bool,
    },
    ProgrammeSelection {
        #[serde(default)]
        category: Option<String>,
        #[serde(default)]
        offset: usize,
        #[serde(default)]
        followed_only: bool,
    },
    EditLibrary {
        version: u64,
        edit: programme_library::Edit,
    },
    ProgrammePacks,
    ProgrammeRulesSettings {
        enabled: Option<bool>,
        ordinary_enabled: Option<bool>,
    },
    PreviewProgrammePack {
        text: String,
    },
    InstallProgrammePack {
        token: u64,
    },
    EnableProgrammePack {
        id: String,
        enabled: bool,
    },
    RemoveProgrammePack {
        id: String,
    },
    MoveProgrammePack {
        id: String,
        up: bool,
    },
    FavoriteProgramme {
        title: String,
        enabled: bool,
    },
    ProgrammeFavoriteStatus {
        title: String,
    },
    ProgrammeFavoriteCandidates {
        title: String,
    },
    MoveNavChannel {
        mode: String,
        channel_id: String,
        target_region: String,
        target_provider: String,
        target_order: Vec<String>,
    },
    MoveNavProvider {
        mode: String,
        source_region: String,
        provider: String,
        target_region: String,
        target_order: Vec<String>,
    },
    PackChannelSelection {
        #[serde(default)]
        pack_id: Option<String>,
    },
    SetPackChannelVisibility {
        pack_id: String,
        keys: Vec<String>,
        visible: bool,
    },
    PackProgrammeSelection {
        #[serde(default)]
        pack_id: Option<String>,
    },
    SetPackProgrammeVisibility {
        pack_id: String,
        rule_ids: Vec<String>,
        visible: bool,
    },
    OpenProgrammeCorrection {
        token: u64,
        programme: String,
        channel: String,
        source: u32,
    },
    NowProgrammeCorrection {
        channel: String,
        source: u32,
        wall: i64,
    },
    SearchProgrammeCorrection {
        token: u64,
        text: String,
    },
    ApplyProgrammeCorrection {
        token: u64,
        wall: i64,
        edit: ProgrammeCorrection,
    },
    ProgrammeChoices {
        token: u64,
        programme: String,
        offset: usize,
    },
    ReleaseContext {
        channel: Option<u64>,
        programme: Option<u64>,
        correction: Option<u64>,
    },
    TrimMemory,
    FlushRecentRoutes,
    PlaybackBinding {
        original: bool,
    },
    SelectProgramme {
        token: u64,
        programme: String,
        channel: String,
        source: Option<u32>,
        wall: i64,
        now: u64,
    },
    ChannelSources {
        id: String,
    },
    SelectSource {
        id: String,
        #[serde(default)]
        source: Option<u32>,
        now: u64,
    },
    Select {
        id: String,
        now: u64,
    },
    RetryEngine {
        id: String,
        engine: super::playback::Engine,
        now: u64,
    },
    SwitchEngine {
        engine: super::playback::Engine,
        now: u64,
    },
    ClearPlaybackPreference {
        id: String,
        player: bool,
    },
    Stop {
        now: u64,
    },
    Media {
        attempt: u64,
        event: MediaEvent,
        failure_code: Option<String>,
        now: u64,
    },
}

pub(crate) type MediaEvent = Event;

impl Core {
    pub(crate) fn request(&mut self, input: Request) -> Result<Value, &'static str> {
        let command: Option<Command> = match input {
            // System, backup & transfer
            Request::RuleFeed {
                summary,
                now,
                credential,
                op,
            } => return self.apply_feed(now, credential, op, summary),
            Request::InspectPlaylist { text, base } => {
                return Ok(
                    json!({"entries": super::catalog::parse(&text, base.as_deref())?.len()}),
                );
            }
            Request::StartUpload { mode, language } => return self.start_upload(mode, language),
            Request::PollUpload => return self.receiver.as_ref().ok_or("transferClosed")?.poll(),
            Request::StopUpload => {
                self.receiver = None;
                return Ok(json!({}));
            }
            Request::Snapshot => return self.snapshot(),
            Request::CompactSnapshot => return self.compact_snapshot(),
            Request::FlushRecentRoutes => return Ok(json!({})),
            Request::Startup {
                language,
                show_adult,
            } => return self.channel_display(language, show_adult, None, true),
            Request::ChannelDisplay {
                known_catalog,
                language,
                show_adult,
            } => return self.channel_display(language, show_adult, known_catalog, false),
            Request::CreateBackup { created, compact } => {
                return self.create_backup(created, compact);
            }
            Request::PreviewBackup { document, missing } => {
                return self.preview_backup(&document, missing);
            }
            Request::CancelBackup { token } => return self.cancel_backup(token),
            Request::RestoreBackup { token } => return self.restore_backup(token),
            Request::ReleaseContext {
                channel,
                programme,
                correction,
            } => return self.release_context(channel, programme, correction),
            Request::TrimMemory => return self.trim_memory(),

            // Sources, channels, favorites, groups & rules
            Request::Import {
                slot,
                name,
                namespace,
                text,
                base,
            } => return self.import(slot, name, namespace, text, base),
            Request::ValidateXtream { text } => return self.validate_xtream(text),
            Request::Subscription { slot } => return self.subscription(slot),
            Request::CommitSource { update } => return self.commit_source(update, false),
            Request::RefreshSource { update } => return self.commit_source(update, true),
            Request::UnchangedSource {
                slot,
                revision,
                checked_at,
            } => return self.unchanged_source(slot, revision, checked_at),
            Request::SetSourceEnabled { slot, enabled } => {
                return self.set_source_enabled(slot, enabled);
            }
            Request::RemoveSource { slot } => return self.remove_source(slot),
            Request::RuleUsage {
                programme,
                curated,
                wall,
            } => return self.rule_usage_in_scope(programme, curated, wall),
            Request::RuleMembers {
                programme,
                curated,
                wall,
                id,
                group,
            } => return self.rule_members_in_scope(programme, curated, wall, &id, &group),
            Request::PreviewRules { text } => return self.preview_rules(text),
            Request::InstallRules { token } => return self.install_rules(token),
            Request::SetRulesEnabled { id, enabled } => return self.set_rules_enabled(id, enabled),
            Request::RemoveRules { id } => {
                return self.update_catalog(true, false, |db, _| {
                    db.remove_rules(&id).map_err(storage_error)
                });
            }
            Request::MoveRules { id, up } => {
                return self.update_catalog(true, false, |db, _| {
                    db.move_rules(&id, up).map_err(storage_error)
                });
            }
            Request::ChannelPage {
                text,
                offset,
                schedule,
            } => return self.channel_page(text, offset, schedule),
            Request::RefreshPlan {
                now,
                busy,
                browsing,
            } => return self.refresh_plan(now, busy, browsing),
            Request::Search { text } => return self.search(text),
            Request::Favorite { id, enabled } => return self.favorite(id, enabled),
            Request::FavoriteBatch { ids, enabled } => return self.favorite_batch(ids, enabled),
            Request::MoveFavorite { id, up } => {
                self.catalog
                    .move_favorite(&self.channels, &id, up)
                    .map_err(storage_error)?;
                return self.personal();
            }
            Request::CreateGroup { name } => {
                self.catalog.create_group(&name)?;
                return self.personal();
            }
            Request::RenameGroup { from, to } => {
                self.catalog.rename_group(&from, &to)?;
                return self.personal();
            }
            Request::RemoveGroup { name } => {
                self.catalog.remove_group(&name).map_err(storage_error)?;
                return self.personal();
            }
            Request::SetMember { name, id, enabled } => return self.set_member(name, id, enabled),
            Request::ChannelNavigation {
                enabled,
                legacy_enabled,
            } => return self.channel_navigation(enabled, legacy_enabled),
            Request::RecordChannelWatch { id } => {
                if let Some(anchor) = self
                    .channels
                    .iter()
                    .find(|c| c.id == id && !c.adult)
                    .and_then(|c| c.anchors.first())
                {
                    self.catalog
                        .record_watch(anchor, watch_timestamp())
                        .map_err(storage_error)?;
                }
                return Ok(json!({}));
            }
            Request::FrequentChannels => {
                let ids = self
                    .catalog
                    .frequent_channels(&self.channels, watch_timestamp())
                    .map_err(storage_error)?;
                return Ok(json!({"frequent_channels": ids}));
            }
            Request::OriginalChannelDirectory => {
                return Ok(json!({"directory": directory::project(&[], &self.raw_channels)}));
            }
            Request::MoveNavChannel {
                mode,
                channel_id,
                target_region,
                target_provider,
                target_order,
            } => {
                return self.move_nav_channel(
                    mode,
                    channel_id,
                    target_region,
                    target_provider,
                    target_order,
                );
            }
            Request::MoveNavProvider {
                mode,
                source_region,
                provider,
                target_region,
                target_order,
            } => {
                return self.move_nav_provider(
                    mode,
                    source_region,
                    provider,
                    target_region,
                    target_order,
                );
            }
            Request::PackChannelSelection { pack_id } => {
                return self.pack_channel_selection(pack_id);
            }
            Request::SetPackChannelVisibility {
                pack_id,
                keys,
                visible,
            } => return self.set_pack_channel_visibility(pack_id, keys, visible),

            // Guide, programmes & editorial library
            Request::GuideCoverage { now } => {
                self.open_guide()?;
                return Ok(
                    json!({"guide_coverage": self.guide.as_ref().unwrap().coverage(&self.channels, now)?}),
                );
            }
            Request::FixtureChannels { terms } => {
                if self.catalog.programme_rules_state()? != "ready" {
                    return Ok(json!({"fixture_channels": []}));
                }
                return Ok(
                    json!({"fixture_channels": fixtures::live_channels(&self.channels, &terms)}),
                );
            }
            Request::PrepareCurated { now } => {
                if self.catalog.programme_rules_state()? != "ready" {
                    return Ok(json!({"curated_ready": false, "curated_reused": false}));
                }
                self.open_guide()?;
                self.guide.as_ref().unwrap().prepare_fixture_index(&self.guide_path);
                let (ready, reused) =
                    self.ensure_curated(now, now, now.saturating_add(guide_policy::SPAN), true)?;
                return Ok(json!({"curated_ready": ready, "curated_reused": reused}));
            }
            Request::PrepareGuideWindow { now, current } => {
                return self.prepare_guide_window(now, current);
            }
            Request::DueGuides { now } => return self.due_guides(now),
            Request::PlaybackGuideDue { candidates, now } => {
                return self.playback_guide_due(&candidates, now);
            }
            Request::AutomaticGuide { id, enabled } => return self.automatic_guide(id, enabled),
            Request::UnchangedGuide {
                id,
                revision,
                validation,
            } => return self.unchanged_guide(id, revision, validation),
            Request::FailedGuide { id, revision } => return self.failed_guide(id, revision),
            Request::GuideReport { now } => return self.guide_report(now),
            Request::GuideSourceList => return self.guide_source_list(),
            Request::UpdateGuideCoverageSnapshot { now } => {
                self.open_guide()?;
                let snapshot = self
                    .guide
                    .as_ref()
                    .unwrap()
                    .update_coverage_snapshot(&self.channels, now)?;
                return Ok(json!({"guide_coverage_snapshot": snapshot}));
            }
            Request::RegisterGuides { version, items } => {
                self.open_guide()?;
                self.guide.as_mut().unwrap().register(version, items)?;
                return Ok(json!({}));
            }
            Request::ManageGuide {
                id,
                version,
                catalog,
                edit,
            } => return self.manage_guide(id, version, catalog, edit),
            Request::ChannelGuide {
                id,
                feed,
                station,
                compact,
                until,
                now,
            } => {
                return self.channel_guide(
                    id,
                    feed,
                    station,
                    if compact {
                        now
                    } else {
                        now.saturating_sub(5 * 3600)
                    },
                    until.unwrap_or_else(|| now.saturating_add(guide_policy::HORIZON)),
                    now,
                );
            }
            Request::GuideOwners { owners, version } => return self.guide_owners(owners, version),
            Request::GuideFeeds => {
                self.open_guide()?;
                let guide = self.guide.as_ref().unwrap();
                let version = super::guide::OwnerVersion {
                    catalog: self.catalog_version,
                    guide: guide.version()?,
                };
                return Ok(
                    json!({ "guide_feeds": guide.feeds()?, "guide_owner_version": version }),
                );
            }
            Request::ReuseStagedGuide { update, now } => {
                self.open_guide()?;
                return Ok(
                    json!({"reuse_staged_guide": self.guide.as_ref().unwrap().reuse_staged(&update, now)?}),
                );
            }
            Request::GuideAccess { id } => {
                self.open_guide()?;
                return Ok(json!({ "guide_access": self.guide.as_ref().unwrap().access(id)? }));
            }
            Request::GuideBinding { id } => return self.guide_binding(id),
            Request::GuideStations { text, feed, offset } => {
                return self.guide_stations(offset, text, feed);
            }
            Request::BindGuide {
                id,
                feed,
                station,
                expected,
            } => return self.bind_guide(expected, id, feed, station),
            Request::ProgrammePattern {
                token,
                programme,
                channel,
                source,
                now,
            } => return self.programme_pattern(token, programme, channel, source, now),
            Request::AdvanceProgrammes {
                token,
                reference,
                focus,
                filter,
                current,
            } => return self.advance_programmes(token, reference, focus, filter, current),
            Request::GuideCandidates { hints } => {
                let sources = self.catalog.sources().map_err(storage_error)?;
                return Ok(json!({"guide_candidates": guide_policy::candidates(&sources, &hints)}));
            }
            Request::ProgrammeWindow {
                reference,
                index,
                filter,
                current,
            } => return self.programme_window_request(reference, index, filter, current),
            Request::GuideWindow {
                reference,
                from,
                until,
                filter,
                current,
            } => return self.guide_window(reference, from, until, filter, current),
            Request::FilterProgrammes { token, filter } => {
                return self.filter_programmes(token, filter);
            }
            Request::LocateAiring { token, anchor } => {
                return self.valid_page(token)?.locate(anchor);
            }
            Request::ProgrammePage { token, offset } => return self.programme_page(token, offset),
            Request::CloseProgrammes { token } => return self.close_programmes(token),
            Request::ProgrammeLibrary {
                text,
                offset,
                followed_only,
            } => return self.programme_library(text, offset, followed_only),
            Request::ProgrammeSelection {
                category,
                offset,
                followed_only,
            } => return self.programme_selection(category.as_deref(), offset, followed_only),
            Request::EditLibrary { version, edit } => return self.edit_library(version, edit),
            Request::ProgrammePacks => {
                return Ok(json!({ "programme_packs": self.catalog.programme_rule_summaries()? }));
            }
            Request::ProgrammeRulesSettings {
                enabled,
                ordinary_enabled,
            } => return self.change_programme_rules_settings(enabled, ordinary_enabled),
            Request::PreviewProgrammePack { text } => return self.preview_programme_pack(text),
            Request::InstallProgrammePack { token } => return self.install_programme_pack(token),
            Request::EnableProgrammePack { id, enabled } => {
                return self.enable_programme_pack(id, enabled);
            }
            Request::RemoveProgrammePack { id } => return self.remove_programme_pack(id),
            Request::MoveProgrammePack { id, up } => return self.move_programme_pack(id, up),
            Request::FavoriteProgramme { title, enabled } => {
                return self.favorite_programme(title, enabled);
            }
            Request::ProgrammeFavoriteStatus { title } => {
                return self.programme_favorite_status(title);
            }
            Request::ProgrammeFavoriteCandidates { title } => {
                return self.programme_favorite_candidates(title);
            }
            Request::PackProgrammeSelection { pack_id } => {
                return self.pack_programme_selection(pack_id, 0);
            }
            Request::SetPackProgrammeVisibility {
                pack_id,
                rule_ids,
                visible,
            } => return self.set_pack_programme_visibility(pack_id, rule_ids, visible),
            Request::OpenProgrammeCorrection {
                token,
                programme,
                channel,
                source,
            } => return self.open_programme_correction(token, programme, channel, source),
            Request::NowProgrammeCorrection {
                channel,
                source,
                wall,
            } => return self.now_programme_correction(channel, source, wall),
            Request::SearchProgrammeCorrection { token, text } => {
                return self.correction_values(token, &text);
            }
            Request::ApplyProgrammeCorrection { token, wall, edit } => {
                return self.apply_programme_correction(token, wall, edit);
            }
            Request::ProgrammeChoices {
                token,
                programme,
                offset,
            } => return self.programme_choices(token, programme, offset),

            // Playback & live control
            // Only Runtime owns the ephemeral subtitle session.
            Request::SubtitleOptions { .. }
            | Request::Subtitles { .. }
            | Request::Translation { .. }
            | Request::Update { .. }
            | Request::SpeechModels { .. } => return Err("invalidRequest"),
            Request::Optimize { enabled } => return self.set_optimize(enabled),
            Request::DefaultPlaybackEngine { engine } => {
                return self.set_default_playback_engine(engine);
            }
            Request::PlaybackBinding { original } => return self.playback_binding(original),
            Request::SelectProgramme {
                token,
                programme,
                channel,
                source,
                wall,
                now,
            } => self.select_programme(token, programme, channel, source, wall, now)?,
            Request::ChannelSources { id } => {
                return Core::channel_sources(
                    &self.channels,
                    &self.raw_channels,
                    &self.playback,
                    id,
                );
            }
            live @ (Request::Select { .. }
            | Request::SelectSource { .. }
            | Request::RetryEngine { .. }
            | Request::SwitchEngine { .. }
            | Request::ClearPlaybackPreference { .. }
            | Request::Stop { .. }
            | Request::Media { .. }) => return self.handle_live_control(live),
        };
        Ok(json!({ "command": command }))
    }
}
