use crate::*;

impl Core {
    pub(super) fn channel_navigation(
        &mut self,
        enabled: Option<bool>,
        legacy_enabled: Option<bool>,
    ) -> Result<Value, &'static str> {
        if let Some(enabled) = enabled {
            self.catalog
                .set_feature_preference("channel_navigation_enabled", enabled)?;
            self.advance_catalog_version();
        } else if let Some(legacy) = legacy_enabled {
            self.catalog
                .0
                .execute(
                    "INSERT OR IGNORE INTO preferences(key,value) VALUES('channel_navigation_enabled',?1)",
                    [if legacy { "1" } else { "0" }],
                )
                .map_err(storage_error)?;
            return Ok(json!({}));
        }
        self.snapshot()
    }

    pub(super) fn move_nav_channel(
        &mut self,
        mode: String,
        channel_id: String,
        target_region: String,
        target_provider: String,
        target_order: Vec<String>,
    ) -> Result<Value, &'static str> {
        let mut overrides = self.catalog.load_nav_layout_overrides();
        let mode_key = directory::NavLayoutOverrides::mode_key(&mode);
        let anchor_for = |id: &str| -> String {
            self.channels
                .iter()
                .find(|c| c.id == id)
                .and_then(|c| c.anchors.first().cloned())
                .unwrap_or_else(|| id.to_owned())
        };
        if target_region != directory::favorites_region() {
            let anchor = anchor_for(&channel_id);
            overrides.channel_moves.insert(
                anchor,
                directory::NavChannelMove {
                    region: target_region.clone(),
                    provider: target_provider.clone(),
                },
            );
        }
        let order_key = directory::NavLayoutOverrides::channel_order_key(
            mode_key,
            &target_region,
            &target_provider,
        );
        let ordered_anchors: Vec<String> = target_order.iter().map(|id| anchor_for(id)).collect();
        overrides.channel_orders.insert(order_key, ordered_anchors);
        self.catalog
            .save_nav_layout_overrides(&overrides)
            .map_err(storage_error)?;
        self.catalog_version += 1;
        self.snapshot()
    }

    pub(super) fn move_nav_provider(
        &mut self,
        mode: String,
        source_region: String,
        provider: String,
        target_region: String,
        target_order: Vec<String>,
    ) -> Result<Value, &'static str> {
        let mut overrides = self.catalog.load_nav_layout_overrides();
        let mode_key = directory::NavLayoutOverrides::mode_key(&mode);
        if source_region != target_region {
            let prefix = format!("{mode_key}|");
            let suffix = format!("|{provider}");
            let mut updated_existing = false;
            for (k, v) in overrides.provider_moves.iter_mut() {
                if k.starts_with(&prefix) && k.ends_with(&suffix) && *v == source_region {
                    *v = target_region.clone();
                    updated_existing = true;
                }
            }
            if !updated_existing {
                let move_key = directory::NavLayoutOverrides::provider_move_key(
                    mode_key,
                    &source_region,
                    &provider,
                );
                overrides
                    .provider_moves
                    .insert(move_key, target_region.clone());
            }
        }
        let order_key = directory::NavLayoutOverrides::provider_order_key(mode_key, &target_region);
        overrides.provider_orders.insert(order_key, target_order);
        self.catalog
            .save_nav_layout_overrides(&overrides)
            .map_err(storage_error)?;
        self.catalog_version += 1;
        self.snapshot()
    }

    pub(super) fn pack_channel_selection(
        &self,
        pack_id: Option<String>,
    ) -> Result<Value, &'static str> {
        let builtins = self
            .catalog
            .builtin_channel_rules()
            .map_err(storage_error)?;
        let all_packs = self.catalog.rule_packs().map_err(storage_error)?;
        let mut enabled_packs: Vec<(String, String, Option<rules::Pack>)> = Vec::new();
        for pack in all_packs {
            if pack.enabled {
                enabled_packs.push((pack.bundle.id.clone(), pack.bundle.name.clone(), Some(pack)));
            }
        }
        if builtins.ordinary {
            enabled_packs.push((
                "".to_owned(),
                directory::ordinary_rule_pack().to_owned(),
                None,
            ));
        }
        if builtins.supplemental {
            enabled_packs.push((
                builtin::SUPPLEMENTAL_ID.to_owned(),
                directory::supplemental_rule_pack().to_owned(),
                None,
            ));
        }
        let hidden_map = self.catalog.load_hidden_by_pack("hidden_channels_by_pack");
        let active_id = pack_id
            .filter(|id| enabled_packs.iter().any(|(pid, _, _)| pid == id))
            .or_else(|| enabled_packs.first().map(|(pid, _, _)| pid.clone()))
            .unwrap_or_default();
        let packs_json: Vec<Value> = enabled_packs
            .iter()
            .map(|(pid, pname, _)| {
                json!({
                    "id": pid,
                    "name": pname,
                    "hidden_count": hidden_map.get(pid).map_or(0, |s| s.len()),
                })
            })
            .collect();

        // Match ALL raw live sources independently against ONLY the active rule pack.
        let mut categories_map: std::collections::BTreeMap<
            String,
            std::collections::BTreeMap<String, Vec<Value>>,
        > = std::collections::BTreeMap::new();
        let mut seen_keys = std::collections::HashSet::new();
        let mut total = 0usize;
        let mut visible_count = 0usize;
        let active_hidden = hidden_map.get(&active_id);

        if let Some((_, _, maybe_pack)) = enabled_packs
            .into_iter()
            .find(|(pid, _, _)| pid == &active_id)
        {
            let single_index = maybe_pack.map(|p| rules::RuleIndex::compile(vec![p]));
            for raw in self.raw_channels.iter() {
                if raw.adult && !self.display.show_adult {
                    continue;
                }
                let matched_target = if let Some(ref idx) = single_index {
                    idx.lookup(
                        raw.origin.slot,
                        &raw.origin.anchor,
                        &raw.origin.name,
                        raw.origin.folded_name(),
                    )
                    .map(|(_, t)| t)
                } else {
                    let wanted_priority = if active_id.is_empty() {
                        builtin::PRIMARY
                    } else {
                        builtin::SUPPLEMENTAL
                    };
                    builtin::channel(raw.origin.station_group)
                        .filter(|((priority, _), _)| *priority == wanted_priority)
                        .map(|(_, t)| t)
                };
                let Some(target) = matched_target else {
                    continue;
                };
                if seen_keys.contains(target.key.as_str()) {
                    continue;
                }
                seen_keys.insert(target.key.clone());
                let region_name = target
                    .region
                    .clone()
                    .filter(|r| !r.is_empty())
                    .unwrap_or_else(|| directory::unspecified_region().to_owned());
                let folder_name = if target.group.is_empty() {
                    directory::uncategorized().to_owned()
                } else {
                    target.group.clone()
                };
                let is_visible = !active_hidden.is_some_and(|set| set.contains(&target.key));
                total += 1;
                if is_visible {
                    visible_count += 1;
                }
                let display_name = if target.key.starts_with("builtin.") || target.name.is_empty() {
                    if !raw.origin.name.trim().is_empty() {
                        raw.origin.name.clone()
                    } else {
                        target.key.clone()
                    }
                } else {
                    self.display
                        .language
                        .as_ref()
                        .and_then(|lang| target.localized.get(lang))
                        .filter(|s| !s.is_empty())
                        .cloned()
                        .unwrap_or_else(|| target.name.clone())
                };
                categories_map
                    .entry(region_name)
                    .or_default()
                    .entry(folder_name)
                    .or_default()
                    .push(json!({
                        "key": target.key,
                        "name": display_name,
                        "visible": is_visible,
                    }));
            }
        }

        let categories_json: Vec<Value> = categories_map
            .into_iter()
            .map(|(cat_name, folders)| {
                let folders_json: Vec<Value> = folders
                    .into_iter()
                    .map(|(f_name, chs)| json!({ "name": f_name, "channels": chs }))
                    .collect();
                json!({ "name": cat_name, "folders": folders_json })
            })
            .collect();

        Ok(json!({
            "packs": packs_json,
            "active_pack": active_id,
            "total": total,
            "visible_count": visible_count,
            "categories": categories_json,
        }))
    }

    pub(super) fn set_pack_channel_visibility(
        &mut self,
        pack_id: String,
        keys: Vec<String>,
        visible: bool,
    ) -> Result<Value, &'static str> {
        let mut hidden_map = self.catalog.load_hidden_by_pack("hidden_channels_by_pack");
        let set = hidden_map.entry(pack_id).or_default();
        for key in keys {
            if visible {
                set.remove(&key);
            } else {
                set.insert(key);
            }
        }
        self.update_catalog(false, false, |db, _| {
            db.save_hidden_by_pack("hidden_channels_by_pack", &hidden_map)
                .map_err(storage_error)
        })
    }
}
