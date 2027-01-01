// Read the final catalogue and EPG decisions without replacing the viewer's active guide page.
use super::{GuideStore, Index, StationKey, database_error, match_row};
use crate::{
    Core,
    catalog::Channel,
    guide_policy,
    programme_preferences::{Editorial, Subject},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Default)]
struct Coverage<'a> {
    channels: HashSet<&'a str>,
    groups: BTreeMap<&'a str, HashSet<&'a str>>,
}

type Usage<'a> = BTreeMap<&'a str, Coverage<'a>>;

impl<'a> Coverage<'a> {
    fn add(&mut self, group: &'a str, channel: &'a str) {
        self.channels.insert(channel);
        self.groups.entry(group).or_default().insert(channel);
    }
}

// Imported pack IDs are always nonempty. Keep the built-in scope read-only,
// separate from installed pack identities and subscription management.
fn programme_pack(target: &crate::programme_rules::Target) -> Option<&str> {
    let (pack, _) = target.id.strip_prefix("programme:")?.split_once('/')?;
    Some(if pack == crate::builtin::PACK {
        ""
    } else {
        pack
    })
}

impl Core {
    fn visit_rule_matches<'a>(
        &'a mut self,
        programme: bool,
        curated: bool,
        wall: i64,
        mut visit: impl FnMut(&'a str, &'a str, &'a Channel, &str),
    ) -> Result<(), &'static str> {
        if programme {
            if !self.catalog.programme_rules_enabled()? {
                return Ok(());
            }
            self.open_guide()?;
            self.open_editorial()?;
            if curated {
                let editorial = self.editorial.as_ref().unwrap();
                let (_, until) = guide_policy::bounds(wall, 0)?;
                self.guide.as_ref().unwrap().visit_curated(
                    &self.channels,
                    wall,
                    until,
                    editorial,
                    false,
                    |channel, _, row, target, manual| {
                        let Some(target) = target else { return Ok(()) };
                        if !manual && let Some(pack) = programme_pack(target) {
                            let title = row
                                .get_ref(3)
                                .map_err(database_error)?
                                .as_str()
                                .map_err(|_| "guideUnavailable")?;
                            visit(pack, editorial.category(target), channel, title);
                        }
                        Ok(())
                    },
                )?;
                return Ok(());
            }
            return self.guide.as_ref().unwrap().programme_usage(
                &self.channels,
                self.editorial.as_ref().unwrap(),
                wall,
                visit,
            );
        }
        let owners: HashMap<_, _> = self
            .channel_rules
            .summaries
            .iter()
            .filter(|pack| pack.enabled)
            .map(|pack| (pack.priority, pack.id.as_str()))
            .collect();
        for channel in self.channels.iter() {
            let owner = match channel.rule_priority {
                Some(crate::builtin::PRIMARY) => "",
                Some(crate::builtin::SUPPLEMENTAL) => crate::builtin::SUPPLEMENTAL_ID,
                Some(priority) => match owners.get(&priority) {
                    Some(id) => *id,
                    None => continue,
                },
                None => continue,
            };
            visit(owner, &channel.group, channel, &channel.name);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn rule_members(
        &mut self,
        programme: bool,
        wall: i64,
        id: &str,
        group: &str,
    ) -> Result<Value, &'static str> {
        self.rule_members_in_scope(programme, false, wall, id, group)
    }
    pub(crate) fn rule_members_in_scope(
        &mut self,
        programme: bool,
        curated: bool,
        wall: i64,
        id: &str,
        group: &str,
    ) -> Result<Value, &'static str> {
        let mut members = BTreeMap::new();
        self.visit_rule_matches(
            programme,
            curated,
            wall,
            |owner, category, channel, title| {
                if owner == id && group == category {
                    members
                        .entry((title.to_owned(), &channel.id))
                        .or_insert(&channel.name);
                }
            },
        )?;
        let rows: Vec<_> = members
            .into_iter()
            .map(|((title, _), channel)| json!({"title": title, "channel": channel}))
            .collect();
        Ok(json!({"rule_members":rows}))
    }

    #[cfg(test)]
    pub(crate) fn rule_usage(&mut self, programme: bool, wall: i64) -> Result<Value, &'static str> {
        self.rule_usage_in_scope(programme, false, wall)
    }
    pub(crate) fn rule_usage_in_scope(
        &mut self,
        programme: bool,
        curated: bool,
        wall: i64,
    ) -> Result<Value, &'static str> {
        let mut usage = Usage::new();
        self.visit_rule_matches(programme, curated, wall, |owner, category, channel, _| {
            usage.entry(owner).or_default().add(category, &channel.id);
        })?;
        let report: BTreeMap<_, _> = usage
            .into_iter()
            .map(|(id, coverage)| {
                let groups: Vec<_> = coverage
                    .groups
                    .into_iter()
                    .map(|(name, ids)| json!({"name":name, "channels":ids.len()}))
                    .collect();
                (
                    id,
                    json!({"channels":coverage.channels.len(), "groups":groups}),
                )
            })
            .collect();
        let summary = json!(report);
        let mut categories = BTreeMap::new();
        if programme && let Some(editorial) = &self.editorial {
            // Category metadata can be displayed even when the guide is empty.
            // Names of built-in programmes are never enumerated.
            for target in editorial.targets.values() {
                if let Some(owner) = programme_pack(target) {
                    categories
                        .entry(owner)
                        .or_insert_with(BTreeSet::new)
                        .insert(editorial.category(target));
                }
            }
        }
        Ok(json!({"rule_usage":summary, "rule_categories":categories}))
    }

    pub(crate) fn pack_programme_selection(
        &mut self,
        pack_id: Option<String>,
        wall: i64,
    ) -> Result<Value, &'static str> {
        let rules_enabled = self.catalog.programme_rules_enabled()?;
        let installed = self.catalog.enabled_programme_pack_catalog()?;
        let ordinary_enabled = self.catalog.ordinary_programme_rules_enabled()?;
        let mut packs_meta: Vec<(String, String)> = installed
            .into_iter()
            .map(|(pid, pname, _)| (pid, pname))
            .collect();
        if ordinary_enabled {
            packs_meta.push((
                "".to_owned(),
                crate::directory::ordinary_rule_pack().to_owned(),
            ));
        }
        let hidden_map = self
            .catalog
            .load_hidden_by_pack("hidden_programmes_by_pack");

        // Collect ONLY programmes that actually match the current EPG guide window
        // (eligible for the right-key curated programme schedule), including ones
        // currently hidden by the user so they can be re-enabled.
        let mut matched_by_pack: BTreeMap<String, BTreeMap<String, (String, String)>> =
            BTreeMap::new();
        if rules_enabled {
            self.open_guide()?;
            self.open_editorial()?;
            let editorial = self.editorial.as_ref().unwrap();
            let now = if wall > 0 {
                wall
            } else {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0)
            };
            let until = now.saturating_add(86_400);
            self.guide.as_ref().unwrap().visit_curated_with_options(
                &self.channels,
                now,
                until,
                editorial,
                false,
                true,
                &[],
                |_, _, row, target, manual| {
                    let Some(target) = target else { return Ok(()) };
                    if manual {
                        return Ok(());
                    }
                    let Some((raw_pack, rid)) = target
                        .id
                        .strip_prefix("programme:")
                        .and_then(|rest| rest.split_once('/'))
                    else {
                        return Ok(());
                    };
                    let owner = if raw_pack == crate::builtin::PACK {
                        ""
                    } else {
                        raw_pack
                    };
                    let cat = editorial.category(target);
                    let display_name = if !target.name.is_empty() {
                        target.name.clone()
                    } else {
                        row.get_ref(3)
                            .ok()
                            .and_then(|v| v.as_str().ok())
                            .unwrap_or(rid)
                            .to_owned()
                    };
                    matched_by_pack
                        .entry(owner.to_owned())
                        .or_default()
                        .entry(rid.to_owned())
                        .or_insert_with(|| {
                            (
                                display_name,
                                if cat.is_empty() {
                                    crate::directory::uncategorized().to_owned()
                                } else {
                                    cat.to_owned()
                                },
                            )
                        });
                    Ok(())
                },
            )?;
        }

        let active_id = pack_id
            .filter(|id| packs_meta.iter().any(|(pid, _)| pid == id))
            .or_else(|| {
                packs_meta
                    .iter()
                    .find(|(pid, _)| matched_by_pack.get(pid).is_some_and(|m| !m.is_empty()))
                    .map(|(pid, _)| pid.clone())
            })
            .or_else(|| packs_meta.first().map(|(pid, _)| pid.clone()))
            .unwrap_or_default();

        let packs_json: Vec<Value> = packs_meta
            .iter()
            .map(|(pid, pname)| {
                let matched = matched_by_pack.get(pid);
                let count = matched.map_or(0, |m| m.len());
                let hidden_count = matched.map_or(0, |m| {
                    hidden_map
                        .get(pid)
                        .map_or(0, |set| m.keys().filter(|rid| set.contains(*rid)).count())
                });
                json!({
                    "id": pid,
                    "name": pname,
                    "count": count,
                    "hidden_count": hidden_count,
                })
            })
            .collect();

        let active_hidden = hidden_map.get(&active_id);
        let mut categories_map: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let mut total = 0usize;
        let mut visible_count = 0usize;
        if let Some(rules) = matched_by_pack.get(&active_id) {
            for (rid, (rname, rcat)) in rules {
                let is_visible = !active_hidden.is_some_and(|set| set.contains(rid));
                total += 1;
                if is_visible {
                    visible_count += 1;
                }
                categories_map.entry(rcat.clone()).or_default().push(json!({
                    "id": rid,
                    "name": rname,
                    "visible": is_visible,
                }));
            }
        }
        let categories_json: Vec<Value> = categories_map
            .into_iter()
            .map(|(name, mut items)| {
                items.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
                json!({ "name": name, "items": items })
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
}

impl GuideStore {
    // Stream the whole six-hour interval. The programme browser's page cap would
    // otherwise undercount channels on large guides. No EPG copy is kept here.
    fn programme_usage<'a>(
        &self,
        channels: &'a [Channel],
        editorial: &'a Editorial,
        wall: i64,
        mut visit: impl FnMut(&'a str, &'a str, &'a Channel, &str),
    ) -> Result<(), &'static str> {
        let (_, until) = guide_policy::bounds(wall, 0)?;
        let tx = self.0.unchecked_transaction().map_err(database_error)?;
        let index = Index::in_window(&tx, wall, until)?;
        let mut bound = HashMap::<&StationKey, Vec<&Channel>>::new();
        for channel in channels {
            if let (_, Some(station)) = index.resolve(channel) {
                bound.entry(station).or_default().push(channel);
            }
        }
        if bound.is_empty() {
            return Ok(());
        }
        let mut query = tx
            .prepare(
                "SELECT feed,station,start,stop,title,subtitle,description FROM airings
             WHERE start < ?2 AND (stop > ?1 OR start >= ?1)",
            )
            .map_err(database_error)?;
        let mut rows = query.query([wall, until]).map_err(database_error)?;
        let mut batch = editorial.batch();
        while let Some(row) = rows.next().map_err(database_error)? {
            let station = StationKey {
                feed: row.get(0).map_err(database_error)?,
                station: row.get(1).map_err(database_error)?,
            };
            let Some(list) = bound.get(&station) else {
                continue;
            };
            let start = row.get(2).map_err(database_error)?;
            let stop = row.get(3).map_err(database_error)?;
            let airing = match_row(&mut batch, row, 4)?;
            for channel in list {
                for origin in &channel.programme_origins {
                    if !channel.has_live_line(origin.slot) {
                        continue;
                    }
                    let subject = Subject {
                        slot: origin.slot,
                        anchor: origin.anchor.clone(),
                        title: airing.key().to_owned(),
                    };
                    let Some((target, false)) = airing.matched(&subject, origin.folded_name())
                    else {
                        continue;
                    };
                    if let Some(pack) = programme_pack(target)
                        && editorial.visible(&target.id, &channel.id, start, stop)
                    {
                        let title = row
                            .get_ref(4)
                            .map_err(database_error)?
                            .as_str()
                            .map_err(|_| "guideUnavailable")?;
                        visit(pack, editorial.category(target), channel, title);
                    }
                }
            }
        }
        Ok(())
    }
}
