use super::{Catalog, Channel, Line, ProgrammeOrigin, Projection, RawChannel};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

impl Catalog {
    #[cfg(test)]
    pub fn channels(&self) -> rusqlite::Result<Vec<Channel>> {
        self.project_merged(self.rule_packs()?, &Default::default())
    }

    pub fn project(
        &self,
        rule_index: &crate::rules::RuleIndex,
        display: &crate::display::Display,
    ) -> rusqlite::Result<Projection> {
        self.build_channels(rule_index, display, true)
    }

    pub fn project_merged(
        &self,
        packs: Vec<crate::rules::Pack>,
        display: &crate::display::Display,
    ) -> rusqlite::Result<Vec<Channel>> {
        Ok(self
            .build_channels(&crate::rules::RuleIndex::compile(packs), display, false)?
            .0)
    }

    fn build_channels(
        &self,
        rule_index: &crate::rules::RuleIndex,
        display: &crate::display::Display,
        include_raw: bool,
    ) -> rusqlite::Result<Projection> {
        struct Row {
            adult: bool,
            station: Option<String>,
            entry_id: i64,
            slot: u32,
            name: String,
            id: String,
            group: String,
            line: Arc<Line>,
            namespace: Arc<str>,
        }
        struct SourceMetadata {
            name: Arc<str>,
            namespace: Arc<str>,
            credential: Option<Arc<str>>,
            agent: Option<Arc<str>>,
        }
        let mut query = self.0.prepare(
            "SELECT e.entry_id, e.slot, e.name, e.channel_id, e.category, e.address, s.name, s.namespace,
                    CASE WHEN sub.kind='xtream' THEN sub.credential_ref END,x.station, a.entry_id IS NOT NULL,
                    CASE WHEN sub.kind='m3u' THEN sub.credential_ref END
             FROM entries e JOIN sources s USING(slot) LEFT JOIN subscriptions sub USING(slot) LEFT JOIN xtream_stations x ON x.slot=e.slot AND x.stream=e.channel_id
             LEFT JOIN adult_entries a ON a.entry_id=e.entry_id
             WHERE NOT EXISTS(SELECT 1 FROM disabled_sources d WHERE d.slot=e.slot)
             ORDER BY e.slot, e.position",
        )?;
        let mut sources = HashMap::new();
        let entries = query
            .query_map([], |row| {
                let slot: u32 = row.get(1)?;
                let source = match sources.entry(slot) {
                    std::collections::hash_map::Entry::Occupied(source) => source.into_mut(),
                    std::collections::hash_map::Entry::Vacant(source) => {
                        source.insert(SourceMetadata {
                            name: row.get::<_, String>(6)?.into(),
                            namespace: row.get::<_, String>(7)?.into(),
                            credential: row.get::<_, Option<String>>(8)?.map(Arc::from),
                            agent: row.get::<_, Option<String>>(11)?.map(Arc::from),
                        })
                    }
                };
                let entry_id = row.get(0)?;
                Ok(Row {
                    station: row.get(9)?,
                    adult: row.get(10)?,
                    entry_id,
                    slot: row.get(1)?,
                    name: row.get(2)?,
                    id: row.get(3)?,
                    group: row.get(4)?,
                    line: Arc::new(Line {
                        entry_id,
                        address: row.get(5)?,
                        source_name: source.name.clone(),
                        credential_ref: source.credential.clone(),
                        agent_ref: source.agent.clone(),
                        source_slot: slot,
                    }),
                    namespace: source.namespace.clone(),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut seen = HashSet::new();
        let mut ambiguous = HashSet::new();
        for entry in &entries {
            if !seen.insert((entry.slot, &entry.namespace, &entry.id)) {
                ambiguous.insert((&entry.namespace, &entry.id));
            }
        }
        drop(seen);
        let anchored: Vec<_> = entries
            .iter()
            .map(|entry| {
                let anchor =
                    if entry.id.is_empty() || ambiguous.contains(&(&entry.namespace, &entry.id)) {
                        format!("entry:{}", entry.entry_id)
                    } else if entry.namespace.is_empty() {
                        serde_json::to_string(&(entry.slot, &entry.id))
                            .expect("serializable channel key")
                    } else {
                        serde_json::to_string(&(&entry.namespace, &entry.id))
                            .expect("serializable channel key")
                    };
                (entry, anchor)
            })
            .collect();
        let builtins = self.builtin_channel_rules()?;
        let mut matched = HashMap::new();
        let mut definitions = HashMap::new();
        let mut folded_names = Vec::with_capacity(anchored.len());
        for (entry, anchor) in &anchored {
            let folded = crate::normalization::fold(&entry.name);
            // Resolve once for both channel grouping and channel-scoped programme evidence.
            let station =
                crate::channel_collections::station(&folded, &entry.line.source_name, &entry.group);
            if let Some((rank, target)) = rule_index
                .lookup(entry.slot, &entry.id, &entry.name, &folded)
                .or_else(|| {
                    if !builtins.ordinary && !builtins.supplemental {
                        return None;
                    }
                    crate::builtin::channel(station).filter(|((priority, _), _)| match *priority {
                        crate::builtin::PRIMARY => builtins.ordinary,
                        crate::builtin::SUPPLEMENTAL => builtins.supplemental,
                        _ => false,
                    })
                })
            {
                let found = matched.entry(anchor.as_str()).or_insert((rank, target));
                if rank < found.0 {
                    *found = (rank, target);
                }
                let definition = definitions
                    .entry(target.key.as_str())
                    .or_insert((rank, target));
                if rank < definition.0 {
                    *definition = (rank, target);
                }
            }
            folded_names.push((folded, station));
        }
        let mut restricted = HashSet::new();
        let mut channels: Vec<Channel> = Vec::new();
        let mut raw = Vec::with_capacity(if include_raw { entries.len() } else { 0 });
        let mut indices = HashMap::new();
        // (region, provider, norm_key, is_4k) -> Vec<(channel_index, first_slot, has_delivery_suffix)>
        let mut unclaimed_indices: HashMap<
            (String, String, String, bool),
            Vec<(usize, u32, bool)>,
        > = HashMap::new();
        let mut contexts = HashMap::new();
        let mut restricted_groups = HashMap::new();
        let mut restricted_targets = HashMap::new();
        let retain_programme_names = self.programme_rules_enabled().unwrap_or(false);
        let hidden_by_pack = self.load_hidden_by_pack("hidden_channels_by_pack");
        for ((entry, anchor), (folded_name, station_group)) in anchored.iter().zip(folded_names) {
            let definition = matched
                .get(anchor.as_str())
                .map(|(_, target)| definitions[target.key.as_str()]);
            let target = definition.map(|(_, target)| target);
            let id = target.map_or_else(|| anchor.clone(), |value| format!("rule:{}", value.key));
            // Skip hidden rule-matched channels from catalog build, EPG matching, and directory
            // projection; keep RawChannel intact so the user can re-enable them in PackSelection.
            if !hidden_by_pack.is_empty()
                && let Some(((priority, _), t)) = definition
            {
                let pack_key: Option<&str> = match priority {
                    crate::builtin::PRIMARY => Some(""),
                    crate::builtin::SUPPLEMENTAL => Some(crate::builtin::SUPPLEMENTAL_ID),
                    _ => None,
                };
                let is_hidden = if let Some(pk) = pack_key {
                    hidden_by_pack
                        .get(pk)
                        .is_some_and(|set| set.contains(&t.key))
                } else {
                    hidden_by_pack.values().any(|set| set.contains(&t.key))
                };
                if is_hidden {
                    if include_raw {
                        raw.push(RawChannel {
                            id: format!("raw:{}:{anchor}", entry.slot),
                            provider: entry.group.clone(),
                            canonical_id: id,
                            adult: entry.adult || crate::display::adult(&entry.name),
                            origin: Arc::new(ProgrammeOrigin {
                                slot: entry.slot,
                                anchor: anchor.clone(),
                                name: entry.name.clone(),
                                station_group,
                                folded_name: OnceLock::new(),
                                line: Arc::clone(&entry.line),
                            }),
                        });
                    }
                    continue;
                }
            }
            let is_entry_restricted = entry.adult
                || crate::display::adult(&entry.name)
                || *restricted_groups
                    .entry(entry.group.as_str())
                    .or_insert_with(|| crate::display::adult(&entry.group))
                || *restricted_groups
                    .entry(entry.line.source_name.as_ref())
                    .or_insert_with(|| crate::display::adult(&entry.line.source_name))
                || target.is_some_and(|t| {
                    *restricted_targets.entry(t.key.as_str()).or_insert_with(|| {
                        t.adult
                            || crate::display::adult(&t.name)
                            || crate::display::adult(&t.group)
                            || t.localized.values().any(|name| crate::display::adult(name))
                    })
                });
            if is_entry_restricted {
                restricted.insert(id.clone());
            }
            let index = if let Some(&existing) = indices.get(&id) {
                existing
            } else {
                let mut channel = Channel {
                    rule_priority: definition.map(|((priority, _), _)| priority),
                    directory_position: target
                        .and_then(|t| t.directory_position)
                        .unwrap_or(u32::MAX),
                    restricted_region: false,
                    adult: false,
                    labels: target
                        .filter(|t| !t.localized.is_empty() && !t.key.starts_with("builtin."))
                        .map(|t| Box::new((t.name.clone(), t.localized.clone()))),
                    id: id.clone(),
                    name: target
                        .filter(|value| !value.key.starts_with("builtin."))
                        .map_or(&entry.name, |value| {
                            display
                                .language
                                .as_ref()
                                .and_then(|lang| value.localized.get(lang))
                                .unwrap_or(&value.name)
                        })
                        .clone(),
                    group: target.map_or(&entry.group, |value| &value.group).clone(),
                    region: target.and_then(|t| t.region.clone()),
                    provider: target
                        .map_or(&entry.group, |t| t.provider.as_ref().unwrap_or(&t.group))
                        .clone(),
                    non_regular: target.is_some_and(|t| t.non_regular),
                    lines: Vec::with_capacity(1),
                    anchors: Vec::with_capacity(1),
                    guide_keys: Vec::new(),
                    guide_ids: Vec::new(),
                    programme_origins: Vec::with_capacity(1),
                };
                let mut group_restricted = false;
                // Only decorate unclaimed identities, once per final channel.
                if target.is_none() {
                    if let Some(((priority, _), grp)) =
                        rule_index.lookup_group(entry.slot, &entry.group)
                    {
                        channel.rule_priority = Some(priority);
                        channel.region = grp.region.clone();
                        channel.group = grp.group.clone();
                        channel.provider = grp.provider.as_ref().unwrap_or(&grp.group).clone();
                        channel.non_regular = grp.non_regular;
                        if grp.adult {
                            group_restricted = true;
                            restricted.insert(channel.id.clone());
                        }
                    } else if builtins.supplemental {
                        contexts
                            .entry((entry.slot, entry.group.as_str()))
                            .or_insert_with(|| {
                                crate::channel_collections::Context::new(
                                    &entry.line.source_name,
                                    &entry.group,
                                )
                            })
                            .classify(&mut channel, &folded_name);
                    }
                }
                if channel.region.as_deref() == Some(crate::directory::mainland_region())
                    && matches!(
                        channel.rule_priority,
                        Some(crate::builtin::PRIMARY | crate::builtin::SUPPLEMENTAL)
                    )
                {
                    crate::directory::mainland_provider(&mut channel);
                }
                // Merge unclaimed regular channels in the same region & provider when
                // they share a normalized station key AND either:
                // (a) at least one entry carries an explicit delivery/line suffix (e.g. "Canale 5" + line-2 variant), or
                // (b) they come from distinct subscription slots outside generic local buckets.
                let merged_index = if target.is_none()
                    && !channel.non_regular
                    && !is_entry_restricted
                    && !group_restricted
                    && let Some(region) = channel.region.as_ref()
                {
                    let (norm_key, is_4k) = crate::rules::channel_key(&folded_name);
                    if !norm_key.is_empty() {
                        let candidate_has_suffix =
                            crate::fingerprint::strip_delivery_suffixes(&folded_name)
                                .0
                                .len()
                                < folded_name.len();
                        let merge_key = (region.clone(), channel.provider.clone(), norm_key, is_4k);
                        let candidates = unclaimed_indices.entry(merge_key).or_default();
                        let found = candidates.iter_mut().find(
                            |(existing_idx, first_slot, existing_has_suffix)| {
                                let same_slot = *first_slot == entry.slot
                                    || channels[*existing_idx]
                                        .programme_origins
                                        .iter()
                                        .any(|o| o.slot == entry.slot);
                                candidate_has_suffix || *existing_has_suffix || !same_slot
                            },
                        );
                        if let Some((existing_idx, _, existing_has_suffix)) = found {
                            let existing = *existing_idx;
                            if (*existing_has_suffix && !candidate_has_suffix)
                                || (*existing_has_suffix == candidate_has_suffix
                                    && entry.name.len() < channels[existing].name.len())
                            {
                                channels[existing].name = entry.name.clone();
                                *existing_has_suffix = candidate_has_suffix;
                            }
                            Some(existing)
                        } else {
                            let new_index = channels.len();
                            candidates.push((new_index, entry.slot, candidate_has_suffix));
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(existing) = merged_index {
                    indices.insert(id, existing);
                    existing
                } else {
                    let index = channels.len();
                    indices.insert(id, index);
                    channels.push(channel);
                    index
                }
            };
            let channel = &mut channels[index];
            let origin = Arc::new(ProgrammeOrigin {
                slot: entry.slot,
                anchor: anchor.clone(),
                station_group,
                folded_name: if retain_programme_names {
                    OnceLock::from(folded_name.into_boxed_str())
                } else {
                    OnceLock::new()
                },
                name: entry.name.clone(),
                line: entry.line.clone(),
            });
            if include_raw {
                raw.push(RawChannel {
                    id: format!("raw:{}", entry.entry_id),
                    provider: entry.group.clone(),
                    canonical_id: channel.id.clone(),
                    adult: false,
                    origin: origin.clone(),
                });
            }
            if !channel.anchors.contains(anchor) {
                channel.anchors.push(anchor.clone());
            }
            let station = if entry.line.credential_ref.is_some() {
                entry.station.as_deref()
            } else {
                Some(entry.id.as_str())
            };
            if let Some(station) = station
                && !entry.id.is_empty()
                && !ambiguous.contains(&(&entry.namespace, &entry.id))
            {
                if !entry.namespace.is_empty() {
                    let key = (entry.namespace.to_string(), station.to_owned());
                    if !channel.guide_keys.contains(&key) {
                        channel.guide_keys.push(key);
                    }
                } else {
                    let lower = station.to_ascii_lowercase();
                    if !channel.guide_ids.contains(&lower) {
                        channel.guide_ids.push(lower);
                    }
                }
            }
            if !channel.programme_origins.iter().any(|candidate| {
                candidate.slot == origin.slot
                    && candidate.anchor == origin.anchor
                    && candidate.name == origin.name
            }) {
                channel.programme_origins.push(origin);
            }
            if !channel.lines.iter().any(|line| {
                line.address == entry.line.address
                    && line.credential_ref == entry.line.credential_ref
            }) {
                channel.lines.push(entry.line.clone());
            }
        }
        display.filter(&mut channels, &mut raw, &restricted);
        Ok((channels, raw))
    }
}
