use super::*;

impl Core {
    pub(super) fn set_rules_enabled(
        &mut self,
        id: String,
        enabled: bool,
    ) -> Result<Value, &'static str> {
        let builtin = match id.as_str() {
            "" => Some(rules::ORDINARY_CHANNEL_RULES),
            crate::builtin::SUPPLEMENTAL_ID => Some(rules::SUPPLEMENTAL_CHANNEL_RULES),
            _ => None,
        };
        self.update_catalog(builtin.is_none(), false, |db, _| {
            if let Some(key) = builtin {
                db.set_feature_preference(key, enabled)
            } else {
                db.set_rules_enabled(&id, enabled).map_err(storage_error)
            }
        })
    }

    pub(super) fn channel_display(
        &mut self,
        language: Option<String>,
        show_adult: bool,
        known_catalog: Option<u64>,
        startup: bool,
    ) -> Result<Value, &'static str> {
        if language
            .as_deref()
            .is_some_and(|lang| !display::supported(lang))
        {
            return Err("invalidLanguage");
        }
        let next = display::Display {
            language,
            show_adult,
        };
        // Resolve history only against the visible, localized projection. Never
        // send raw routes or build navigation data on the startup path.
        let result = |core: &Self, channels: &[Channel], raw: &[catalog::RawChannel], version| {
            if !startup {
                return core.snapshot_for(channels, raw, &core.channel_rules, version);
            }
            let anchor = core.catalog.last_anchor().map_err(storage_error)?;
            let resume = anchor.and_then(|id| {
                channels
                    .iter()
                    .find(|channel| !channel.adult && channel.anchors.contains(&id))
            });
            Ok(json!({
                "catalog_version":version,
                "resume_channel":resume,
                "channel_navigation_enabled":core.catalog.feature_preference("channel_navigation_enabled", true)?,
                "programme_rules_settings":core.programme_rules_settings()?,
            }))
        };
        let can_patch = known_catalog == Some(self.catalog_version);
        if self.display == next {
            return if can_patch {
                Ok(json!({"catalog_version":self.catalog_version,"channel_names":{}}))
            } else {
                result(
                    self,
                    &self.channels,
                    &self.raw_channels,
                    self.catalog_version,
                )
            };
        }
        if self.display.show_adult == next.show_adult {
            let mut changes = serde_json::Map::new();
            // Playback shares this projection. Avoid cloning every route when
            // the requested locale leaves all visible labels unchanged.
            let language = next.language.as_deref();
            let first = self
                .channels
                .iter()
                .position(|c| c.changed_label(language).is_some());
            if let Some(start) = first {
                for channel in &mut std::sync::Arc::make_mut(&mut self.channels)[start..] {
                    if channel.relabel(language) && can_patch {
                        changes.insert(channel.id.clone(), Value::String(channel.name.clone()));
                    }
                }
            }
            let version = self.catalog_version + 1;
            let reply = if can_patch {
                json!({"catalog_version":version, "channel_names":changes})
            } else {
                result(self, &self.channels, &self.raw_channels, version).inspect_err(|_| {
                    if let Some(start) = first {
                        for channel in &mut std::sync::Arc::make_mut(&mut self.channels)[start..] {
                            channel.relabel(self.display.language.as_deref());
                        }
                    }
                })?
            };
            self.display = next;
            self.advance_catalog_version();
            return Ok(reply);
        }
        let (channels, raw) = self
            .catalog
            .project(&self.channel_rules, &next)
            .map_err(storage_error)?;
        let reply = result(self, &channels, &raw, self.catalog_version + 1)?;
        self.display = next;
        self.publish_catalog((channels, raw));
        Ok(reply)
    }

    pub(super) fn preview_rules(&mut self, text: String) -> Result<Value, &'static str> {
        let bundle = rules::parse_bundle(&text)?;
        let mut packs = self.catalog.rule_packs().map_err(storage_error)?;
        let replacing = packs.iter().any(|pack| pack.bundle.id == bundle.id);
        let id = bundle.id.clone();
        let name = bundle.name.clone();
        let count = bundle.rule_count();
        rules::insert_candidate(&mut packs, bundle.clone());
        let projected = self
            .catalog
            .project_merged(packs, &self.display)
            .map_err(storage_error)?;
        self.next_preview += 1;
        self.preview = Some((self.next_preview, self.catalog_version, bundle));
        Ok(json!({ "preview": {
            "token": self.next_preview, "id": id, "name": name, "rules": count, "replacing": replacing,
            "before": self.channels.len(), "after": projected.len(),
            "mapped": projected.iter().filter(|channel| channel.id.starts_with("rule:")).count()
        }}))
    }

    pub(super) fn install_rules(&mut self, token: u64) -> Result<Value, &'static str> {
        if !self
            .preview
            .as_ref()
            .is_some_and(|(id, version, _)| *id == token && *version == self.catalog_version)
        {
            return Err("stalePreview");
        }
        let (_, _, bundle) = self.preview.take().expect("validated preview");
        self.update_catalog(true, false, |db, _| {
            db.install_rules(&bundle).map_err(storage_error)
        })
    }

    fn matching_channels(&mut self, text: &str, schedule: bool) -> Vec<&String> {
        if text.trim().is_empty() {
            return if schedule {
                self.channels.iter().map(|c| &c.id).collect()
            } else {
                vec![]
            };
        }
        if self
            .channel_search
            .as_ref()
            .is_none_or(|(v, _)| *v != self.catalog_version)
        {
            let rows = self.channels.iter().map(|c| {
                let mut fields = c.name.clone();
                for label in [
                    Some(c.group.as_str()),
                    c.region.as_deref(),
                    Some(&c.provider),
                ]
                .into_iter()
                .flatten()
                .chain(c.programme_origins.iter().map(|o| o.name.as_str()))
                {
                    if !label.is_empty() && label != c.name {
                        fields.push('\0');
                        fields.push_str(label);
                    }
                }
                fields
            });
            self.channel_search = Some((self.catalog_version, lookup::Index::new(rows)));
        }
        self.channel_search
            .as_ref()
            .unwrap()
            .1
            .matches(text, schedule)
            .into_iter()
            .map(|i| &self.channels[i].id)
            .collect()
    }

    pub(super) fn search(&mut self, text: String) -> Result<Value, &'static str> {
        Ok(json!({ "channel_matches": self.matching_channels(&text, false) }))
    }

    pub(super) fn channel_page(
        &mut self,
        text: String,
        offset: usize,
        schedule: bool,
    ) -> Result<Value, &'static str> {
        let matches = self.matching_channels(&text, schedule);
        let size = if schedule { 100 } else { 10 };
        let total = matches.len();
        let ids: Vec<_> = matches.into_iter().skip(offset).take(size).collect();
        Ok(json!({"channel_page":{"ids":ids,"total":total,"size":size,"offset":offset}}))
    }

    fn anchors_for<'a>(
        channels: &'a [Channel],
        raw: &'a [catalog::RawChannel],
        id: &str,
    ) -> Result<&'a [String], &'static str> {
        let channel = catalog::lookup(channels, raw, id)?;
        if let Some(merged) = channels
            .iter()
            .find(|c| c.anchors.iter().any(|a| channel.anchors.contains(a)))
        {
            return Ok(merged.anchors.as_slice());
        }
        Ok(channel.anchors)
    }

    pub(super) fn favorite(&mut self, id: String, enabled: bool) -> Result<Value, &'static str> {
        let anchors = Self::anchors_for(&self.channels, &self.raw_channels, &id)?;
        self.catalog
            .favorite(anchors, enabled)
            .map_err(storage_error)?;
        self.personal()
    }

    pub(super) fn favorite_batch(
        &mut self,
        ids: Vec<String>,
        enabled: bool,
    ) -> Result<Value, &'static str> {
        let mut selected = Vec::with_capacity(ids.len());
        let mut seen = std::collections::HashSet::with_capacity(ids.len());
        for id in &ids {
            let anchors = Self::anchors_for(&self.channels, &self.raw_channels, id)?;
            if let Some(first) = anchors.first()
                && seen.insert(first.as_str())
            {
                selected.push(anchors);
            }
        }
        self.catalog
            .favorite_sets(selected, enabled)
            .map_err(storage_error)?;
        self.personal()
    }

    pub(super) fn set_member(
        &mut self,
        name: String,
        id: String,
        enabled: bool,
    ) -> Result<Value, &'static str> {
        let anchors = Self::anchors_for(&self.channels, &self.raw_channels, &id)?;
        self.catalog
            .set_member(&name, anchors, enabled)
            .map_err(storage_error)?;
        self.personal()
    }

    pub(super) fn channel_sources(
        channels: &[Channel],
        raw: &[catalog::RawChannel],
        playback: &std::sync::Mutex<Playback>,
        id: String,
    ) -> Result<Value, &'static str> {
        let channel = catalog::lookup(channels, raw, &id)?;
        let player = playback.lock().map_err(|_| "internalError")?;
        Ok(player.source_details(&channel))
    }
}
