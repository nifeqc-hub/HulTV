use super::*;

pub(super) struct ProjectedProgrammes {
    pub bounds: (i64, i64),
    pub guide_version: u64,
    pub refill_at: Option<i64>,
    pub last_start: Option<i64>,
    pub items: Vec<programmes::Programme>,
}

impl Core {
    fn programme_channel_favourites(&self) -> std::collections::HashMap<String, usize> {
        self.catalog
            .favorite_channels(&self.channels)
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(rank, id)| (id.to_owned(), rank))
            .collect()
    }

    pub(super) fn programme_failed_lines(&self) -> Result<playback::FailedLines, &'static str> {
        // Copy bounded observations under the lock. Guide-page projection
        // resolves source availability against the catalog after releasing it.
        Ok(self
            .playback
            .lock()
            .map_err(|_| "internalError")?
            .failed_lines())
    }

    pub(super) fn guide_window(
        &mut self,
        reference: Option<i64>,
        from: i64,
        until: i64,
        filter: discovery::Filter,
        current: Option<String>,
    ) -> Result<Value, &'static str> {
        self.open_guide()?;
        let reference = reference.unwrap_or(from);
        let bounds = (from, until);
        let curated = filter.curated;
        if curated && self.catalog.programme_rules_state()? != "ready" {
            return Err("programmeRulesUnavailable");
        }
        // A request for the same interval may move the clock or change the filter.
        // Never extend a truncated result to cover a different interval.
        if let Some(page) = self.guide_page.as_ref()
            && page.curated == curated
            && page.catalog_version == self.catalog_version
            && page.matching_version == self.matching_version
            && (page.bounds == bounds
                || (!curated
                    && filter.compact
                    && reference == from
                    && page.can_slide_search(from, until)
                    && !self
                        .guide
                        .as_ref()
                        .unwrap()
                        .has_starts(page.bounds.1, until)?))
            && page.guide_version == self.guide.as_ref().unwrap().version()?
        {
            let (favourite_channels, failed_lines) = self.programme_selection_context(curated)?;
            let page = self.guide_page.as_mut().unwrap();
            if page.programme_version != self.programme_version {
                programmes::refresh_preferences(
                    &mut page.programmes,
                    self.editorial.as_ref().ok_or("programmeStorage")?,
                );
                page.programme_version = self.programme_version;
            }
            self.next_guide_page += 1;
            page.bounds = bounds;
            page.token = self.next_guide_page;
            page.favourite_channels = favourite_channels;
            page.failed_lines = failed_lines;
            page.refresh(reference, current.as_deref(), filter);
            return page.response(0);
        }
        self.open_editorial()?;
        let guide = self.guide.as_ref().unwrap();
        let editorial = self.editorial.as_ref().unwrap();
        let (window, eligible) = if curated {
            let (window, pairs) = if fixtures::names(&filter.fixture_terms).is_empty() {
                guide.curated_window(&self.channels, from, until, editorial)?
            } else {
                guide.collect_window(&self.channels, from, until, editorial, true)?
            };
            (window, Some(pairs))
        } else {
            (guide.window(&self.channels, from, until)?, None)
        };
        let guide_version = window.version;
        let refill_at = window.refill_at;
        let previous = self
            .guide_page
            .as_ref()
            .filter(|page| {
                page.matching_version == self.matching_version
                    && page.catalog_version == self.catalog_version
            })
            .map(|page| page.programmes.as_slice())
            .unwrap_or_default();
        let (mut programmes, _) = programmes::project_schedule(
            window,
            self.editorial.as_ref().unwrap(),
            None,
            reference,
            previous,
            eligible.as_ref(),
        );
        let last_start = if curated {
            fixtures::Hints::new(&self.channels).apply(&mut programmes, reference);
            None
        } else {
            self.guide.as_ref().unwrap().last_start()?
        };
        self.publish_programmes(
            ProjectedProgrammes {
                bounds,
                guide_version,
                refill_at,
                last_start,
                items: programmes,
            },
            reference,
            filter,
            current.as_deref(),
        )
    }

    fn programme_selection_context(
        &self,
        curated: bool,
    ) -> Result<
        (
            std::collections::HashMap<String, usize>,
            playback::FailedLines,
        ),
        &'static str,
    > {
        if curated {
            Ok((
                self.programme_channel_favourites(),
                self.programme_failed_lines()?,
            ))
        } else {
            Ok(Default::default())
        }
    }

    pub(super) fn publish_programmes(
        &mut self,
        projection: ProjectedProgrammes,
        reference: i64,
        filter: discovery::Filter,
        current: Option<&str>,
    ) -> Result<Value, &'static str> {
        let ProjectedProgrammes {
            bounds,
            guide_version,
            refill_at,
            last_start,
            items: mut programmes,
        } = projection;
        let curated = filter.curated;
        if curated {
            let terms = fixtures::names(&filter.fixture_terms);
            programmes.retain(|p| p.recognition.is_some() || fixtures::selected(p, &terms));
        }
        let (favourite_channels, failed_lines) = self.programme_selection_context(curated)?;
        let editorial = self.editorial.as_mut().ok_or("programmeStorage")?;
        editorial.observe((guide_version, self.catalog_version), &programmes);
        if curated
            && bounds.0 == reference
            && bounds.1.saturating_sub(bounds.0) == guide_policy::SPAN
        {
            editorial.collection_scan = Some(bounds.0);
        }
        self.next_guide_page += 1;
        let token = self.next_guide_page;
        let discovery =
            discovery::Discovery::new(&programmes, reference, refill_at, current, filter);
        self.guide_page = Some(GuidePage {
            curated,
            last_start,
            bounds,
            token,
            guide_version,
            catalog_version: self.catalog_version,
            programme_version: self.programme_version,
            matching_version: self.matching_version,
            programmes,
            discovery,
            favourite_channels,
            failed_lines,
            route_catalog: self.channels.clone(),
        });
        self.guide_page.as_ref().unwrap().response(0)
    }

    pub(super) fn advance_programmes(
        &mut self,
        token: u64,
        reference: i64,
        focus: Option<String>,
        filter: discovery::Filter,
        current: Option<String>,
    ) -> Result<Value, &'static str> {
        let page = self
            .guide_page
            .as_ref()
            .filter(|p| p.token == token)
            .ok_or("staleProgramme")?;
        let anchor = focus.as_deref().and_then(|id| page.focus_anchor(id));
        let (mut from, mut until) = page.bounds;
        let replace = reference >= until || page.needs_new_window(reference);
        if replace {
            let width = until.checked_sub(from).ok_or("invalidWindow")?;
            from = reference;
            until = from.checked_add(width).ok_or("invalidWindow")?;
        }
        let personal_refresh = filter.curated
            && filter.personal_picks
            && (replace
                || page.matching_version != self.matching_version
                || (
                    page.guide_version,
                    page.catalog_version,
                    page.programme_version,
                ) != self.programme_versions()?);
        let mut reply = if personal_refresh {
            self.quick_programmes(reference, 0, filter, current)?
        } else {
            self.guide_window(Some(reference), from, until, filter, current)?
        };
        if let Some((position, anchor)) = anchor {
            let (restored, exact) = self
                .guide_page
                .as_ref()
                .unwrap()
                .first_page_focus(position, anchor);
            reply["guide_page"]["restored"] = json!(restored);
            if exact {
                reply["guide_page"]["restored_from"] = json!({"token":token,"id":focus});
            }
        }
        Ok(reply)
    }

    pub(super) fn programme_pattern(
        &mut self,
        token: u64,
        programme: String,
        channel: String,
        source: u32,
        now: i64,
    ) -> Result<Value, &'static str> {
        self.open_editorial()?;
        let page = self.valid_page(token)?;
        let choice = page
            .airing(&programme)?
            .choices_for(&channel, Some(source))
            .next()
            .ok_or("staleProgramme")?;
        let channel = self
            .channels
            .iter()
            .find(|c| c.id == channel)
            .ok_or("channelUnavailable")?;
        let pattern = self.guide.as_ref().unwrap().pattern(
            channel,
            choice,
            self.editorial.as_ref().unwrap(),
            page.guide_version,
            now,
        )?;
        Ok(json!({"programme_pattern":pattern}))
    }

    pub(super) fn filter_programmes(
        &mut self,
        token: u64,
        filter: discovery::Filter,
    ) -> Result<Value, &'static str> {
        let page = self
            .guide_page
            .as_mut()
            .filter(|p| p.token == token)
            .ok_or("staleProgramme")?;
        page.discovery.filter(&page.programmes, filter);
        page.response(0)
    }

    pub(super) fn programme_page(
        &mut self,
        token: u64,
        offset: usize,
    ) -> Result<Value, &'static str> {
        let page = self
            .guide_page
            .as_ref()
            .filter(|p| p.token == token)
            .ok_or("staleProgramme")?;
        page.response(offset)
    }

    pub(super) fn close_programmes(&mut self, token: u64) -> Result<Value, &'static str> {
        if self.guide_page.as_ref().is_some_and(|p| p.token == token) {
            self.guide_page = None;
        }
        Ok(json!({}))
    }

    pub(super) fn programme_library(
        &mut self,
        text: String,
        offset: usize,
        followed_only: bool,
    ) -> Result<Value, &'static str> {
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| "invalidWindow")?
            .as_secs() as i64;
        self.programme_library_at(text, offset, wall, followed_only)
    }

    pub(crate) fn programme_library_at(
        &mut self,
        text: String,
        offset: usize,
        wall: i64,
        followed_only: bool,
    ) -> Result<Value, &'static str> {
        self.open_editorial()?;
        let version = self.prepare_library_targets(wall)?;
        let editorial = self.editorial.as_ref().unwrap();
        let list = if followed_only {
            editorial.library.list(
                editorial.followed_targets(),
                &text,
                offset,
                self.programme_version,
            )
        } else {
            editorial.library.list(
                editorial.library_targets(Some(version)),
                &text,
                offset,
                self.programme_version,
            )
        };
        Ok(json!({ "programme_library": list }))
    }

    pub(super) fn programme_selection(
        &mut self,
        category: Option<&str>,
        offset: usize,
        followed_only: bool,
    ) -> Result<Value, &'static str> {
        self.open_editorial()?;
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| "invalidWindow")?
            .as_secs() as i64;
        let version = self.prepare_library_targets(wall)?;
        let editorial = self.editorial.as_ref().unwrap();
        let selection = if followed_only {
            editorial.library.selection(
                editorial.followed_targets(),
                category,
                offset,
                self.programme_version,
                true,
            )
        } else {
            editorial.library.selection(
                editorial.library_targets(Some(version)),
                category,
                offset,
                self.programme_version,
                false,
            )
        };
        Ok(json!({ "programme_library": selection }))
    }

    fn prepare_library_targets(&mut self, wall: i64) -> Result<(u64, u64), &'static str> {
        self.open_guide()?;
        let guide = self.guide.as_ref().unwrap();
        let mut version = (guide.version()?, self.catalog_version);
        let editorial = self.editorial.as_mut().unwrap();
        if editorial.rules_enabled
            && (!editorial.observed(version)
                || editorial.collection_scan.is_none_or(|last| {
                    last.div_euclid(guide_policy::SPAN) != wall.div_euclid(guide_policy::SPAN)
                }))
        {
            let (from, until) = guide_policy::bounds(wall, 0)?;
            let (window, pairs) = guide.curated_window(&self.channels, from, until, editorial)?;
            version = (window.version, self.catalog_version);
            let (items, _) =
                programmes::project_schedule(window, editorial, None, wall, &[], Some(&pairs));
            editorial.observe(version, &items);
            editorial.collection_scan = Some(wall);
        }
        Ok(version)
    }

    pub(super) fn edit_library(
        &mut self,
        version: u64,
        edit: programme_library::Edit,
    ) -> Result<Value, &'static str> {
        if version != self.programme_version {
            return Err("staleProgramme");
        }
        self.open_editorial()?;
        let changes_membership = matches!(
            edit,
            programme_library::Edit::Block { .. } | programme_library::Edit::Schedule { .. }
        );
        let editorial = self.editorial.as_mut().unwrap();
        if let Err(error) = editorial
            .library
            .edit(&mut self.catalog, &editorial.targets, edit)
        {
            // A rejected rename or a failed commit may have changed the working copy.
            match programme_library::Library::read(&self.catalog) {
                Ok(saved) => editorial.library = saved,
                Err(_) => self.editorial = None,
            }
            return Err(error);
        }
        self.programme_version += 1;
        if changes_membership {
            self.matching_version = self.programme_version;
        }
        self.correction = None;
        Ok(json!({}))
    }

    pub(super) fn preview_programme_pack(&mut self, text: String) -> Result<Value, &'static str> {
        if !self.catalog.programme_rules_enabled()? {
            return Err("programmeRulesDisabled");
        }
        self.programme_rule_preview = None;
        let preview = programme_rules::parse(&text).and_then(|bundle| {
            self.catalog
                .verify_programme_pack(&bundle)
                .map(|replacing| (bundle, replacing))
        });
        let (bundle, replacing) = match preview {
            Ok(value) => value,
            Err(error) => {
                self.catalog
                    .set_feature_preference("programme_rules_import_error", true)?;
                self.mark_programmes_changed();
                return Err(error);
            }
        };
        self.next_preview += 1;
        let token = self.next_preview;
        let response = json!({ "programme_preview": {
                    "token": token, "id": bundle.id, "name": bundle.name, "count": bundle.programmes.len(),
                    "content_version": bundle.content_version, "replacing": replacing
                } });
        self.programme_rule_preview = Some((token, self.programme_version, bundle));
        Ok(response)
    }

    pub(super) fn install_programme_pack(&mut self, token: u64) -> Result<Value, &'static str> {
        if !self.catalog.programme_rules_enabled()? {
            return Err("programmeRulesDisabled");
        }
        if !self
            .programme_rule_preview
            .as_ref()
            .is_some_and(|(candidate, version, _)| {
                *candidate == token && *version == self.programme_version
            })
        {
            return Err("staleProgrammeRules");
        }
        let (_, _, bundle) = self
            .programme_rule_preview
            .take()
            .expect("verified programme preview");
        self.catalog.install_programme_pack(&bundle)?;
        self.catalog
            .set_feature_preference("programme_rules_import_error", false)?;
        self.mark_programmes_changed();
        Ok(json!({
            "programme_packs": self.catalog.programme_rule_summaries()?,
            "programme_rules_settings": self.programme_rules_settings()?,
        }))
    }

    pub(super) fn change_programme_rules_settings(
        &mut self,
        enabled: Option<bool>,
        ordinary_enabled: Option<bool>,
    ) -> Result<Value, &'static str> {
        if let Some(enabled) = enabled {
            self.catalog
                .set_feature_preference("programme_rules_enabled", enabled)?;
        }
        if let Some(enabled) = ordinary_enabled {
            self.catalog
                .set_feature_preference("ordinary_programme_rules_enabled", enabled)?;
        }
        if enabled.is_some() || ordinary_enabled.is_some() {
            self.catalog
                .set_feature_preference("programme_rules_import_error", false)?;
            self.programme_rule_preview = None;
            self.curated_schedule = None;
            if self.guide_page.as_ref().is_some_and(|page| page.curated) {
                self.guide_page = None;
            }
            if enabled == Some(false) {
                self.editorial = None;
                self.guide = None;
            }
            self.mark_programmes_changed();
        }
        Ok(json!({"programme_rules_settings": self.programme_rules_settings()?}))
    }

    pub(super) fn enable_programme_pack(
        &mut self,
        id: String,
        enabled: bool,
    ) -> Result<Value, &'static str> {
        self.catalog.enable_programme_pack(&id, enabled)?;
        self.catalog
            .set_feature_preference("programme_rules_import_error", false)?;
        self.mark_programmes_changed();
        Ok(json!({
            "programme_packs": self.catalog.programme_rule_summaries()?,
            "programme_rules_settings": self.programme_rules_settings()?,
        }))
    }

    pub(super) fn remove_programme_pack(&mut self, id: String) -> Result<Value, &'static str> {
        self.catalog.remove_programme_pack(&id)?;
        self.catalog
            .set_feature_preference("programme_rules_import_error", false)?;
        self.mark_programmes_changed();
        Ok(json!({
            "programme_packs": self.catalog.programme_rule_summaries()?,
            "programme_rules_settings": self.programme_rules_settings()?,
        }))
    }

    pub(super) fn move_programme_pack(
        &mut self,
        id: String,
        up: bool,
    ) -> Result<Value, &'static str> {
        self.catalog.move_programme_pack(&id, up)?;
        self.mark_programmes_changed();
        Ok(json!({ "programme_packs": self.catalog.programme_rule_summaries()? }))
    }

    pub(super) fn favorite_programme(
        &mut self,
        title: String,
        enabled: bool,
    ) -> Result<Value, &'static str> {
        let saved = self.catalog.set_user_programme_favorite(&title, enabled)?;
        self.curated_schedule = None;
        if self.guide_page.as_ref().is_some_and(|page| page.curated) {
            self.guide_page = None;
        }
        self.mark_programmes_changed();
        Ok(json!({
            "saved": saved,
            "programme_packs": self.catalog.programme_rule_summaries()?,
            "programme_rules_settings": self.programme_rules_settings()?,
        }))
    }

    pub(super) fn programme_favorite_status(&self, title: String) -> Result<Value, &'static str> {
        Ok(json!({
            "saved": self.catalog.user_programme_favorited(&title)?,
        }))
    }

    pub(super) fn programme_favorite_candidates(
        &self,
        title: String,
    ) -> Result<Value, &'static str> {
        let mut out = Vec::new();
        for keyword in super::programme_rules::programme_favorite_candidates(&title) {
            let saved = self.catalog.user_programme_keyword_favorited(&keyword)?;
            out.push(json!({ "keyword": keyword, "saved": saved }));
        }
        Ok(json!({ "candidates": out }))
    }

    pub(super) fn open_programme_correction(
        &mut self,
        token: u64,
        programme: String,
        channel: String,
        source: u32,
    ) -> Result<Value, &'static str> {
        let page = self.valid_page(token)?;
        let item = page.airing(&programme)?;
        let choice = item
            .choices_for(&channel, Some(source))
            .next()
            .ok_or("staleProgramme")?;
        let favourites = page
            .programmes
            .iter()
            .filter(|entry| entry.channels.iter().any(|route| route.id == channel))
            .filter_map(|entry| {
                entry
                    .recognition
                    .as_ref()
                    .map(|item| item.target.id.clone())
            })
            .collect();
        let token = self.next_correction + 1;
        let context = CorrectionContext {
            token,
            versions: (
                page.guide_version,
                page.catalog_version,
                page.programme_version,
            ),
            subject: choice.subject(),
            title: item.title.clone(),
            channel: choice.name.clone(),
            source: choice.source_name.clone(),
            current: choice.recognition.clone(),
            start: choice.start,
            stop: choice.stop,
            live: false,
            channel_targets: favourites,
        };
        self.next_correction = token;
        self.correction = Some(context);
        self.correction_values(token, "")
    }

    pub(super) fn now_programme_correction(
        &mut self,
        channel: String,
        source: u32,
        wall: i64,
    ) -> Result<Value, &'static str> {
        self.open_guide()?;
        self.open_editorial()?;
        let selected = self
            .channels
            .iter()
            .find(|c| c.id == channel)
            .ok_or("channelUnavailable")?;
        let window = self.guide.as_ref().unwrap().window(
            std::slice::from_ref(selected),
            wall,
            wall.saturating_add(1),
        )?;
        let guide_version = window.version;
        let (items, _) = programmes::project(
            window,
            self.editorial.as_ref().unwrap(),
            Some((&channel, source)),
            wall,
        );
        self.editorial
            .as_mut()
            .unwrap()
            .observe((guide_version, self.catalog_version), &items);
        let mut items = items.iter().filter_map(|item| {
            item.channels
                .iter()
                .find(|choice| choice.live)
                .map(|choice| (item, choice))
        });
        let (item, choice) = items.next().ok_or("noProgrammeCorrection")?;
        if items.next().is_some() {
            return Err("ambiguousProgrammeCorrection");
        }
        self.next_correction += 1;
        let token = self.next_correction;
        self.correction = Some(CorrectionContext {
            token,
            versions: (guide_version, self.catalog_version, self.programme_version),
            subject: choice.subject(),
            title: item.title.clone(),
            channel: choice.name.clone(),
            source: choice.source_name.clone(),
            current: choice.recognition.clone(),
            start: choice.start,
            stop: choice.stop,
            live: true,
            channel_targets: item
                .recognition
                .iter()
                .map(|value| value.target.id.clone())
                .collect(),
        });
        self.correction_values(token, "")
    }

    pub(super) fn apply_programme_correction(
        &mut self,
        token: u64,
        wall: i64,
        edit: ProgrammeCorrection,
    ) -> Result<Value, &'static str> {
        let correction = self
            .correction
            .as_ref()
            .filter(|item| item.token == token)
            .ok_or("staleProgramme")?;
        if correction.versions != self.programme_versions()?
            || (correction.live && !programmes::live_at(correction.start, correction.stop, wall))
        {
            return Err("staleProgramme");
        }
        let current = correction.current.as_ref();
        match edit {
            ProgrammeCorrection::Assign { target } => {
                if !self
                    .editorial
                    .as_ref()
                    .is_some_and(|value| value.knows(&target))
                {
                    return Err("invalidProgrammeCorrection");
                }
                self.catalog
                    .set_programme_correction(&correction.subject, Some(&target))?;
            }
            ProgrammeCorrection::Automatic => self
                .catalog
                .set_programme_correction(&correction.subject, None)?,
            ProgrammeCorrection::Feature { category } if current.is_none() => self
                .catalog
                .feature_programme(&correction.subject, &correction.title, &category)?,
            ProgrammeCorrection::Feature { .. } => {
                return Err("invalidProgrammeCorrection");
            }
            ProgrammeCorrection::RemoveFeatured => {
                let id = current
                    .filter(|value| value.featured)
                    .ok_or("invalidProgrammeCorrection")?
                    .target
                    .id
                    .as_str();
                self.catalog.remove_featured_programme(id)?;
            }
            ProgrammeCorrection::Category { value } => {
                let id = current
                    .ok_or("invalidProgrammeCorrection")?
                    .target
                    .id
                    .as_str();
                self.catalog.set_programme_category(id, value.as_deref())?;
            }
        }
        let previous = self.editorial.take();
        self.mark_programmes_changed();
        if let Some(previous) = previous {
            self.editorial = Some(previous.reload_personal(&self.catalog)?);
        }
        Ok(json!({}))
    }

    pub(super) fn select_programme(
        &mut self,
        token: u64,
        programme: String,
        channel: String,
        source: Option<u32>,
        wall: i64,
        now: u64,
    ) -> Result<Option<Command>, &'static str> {
        let page = self.valid_page(token)?;
        let choice = page
            .airing(&programme)
            .ok()
            .and_then(|item| {
                item.choices_for(&channel, source)
                    .find(|choice| programmes::live_at(choice.start, choice.stop, wall))
            })
            .ok_or("programmeNotLive")?;
        self.select(&channel, now, Some(choice.source_slot))
    }
}
