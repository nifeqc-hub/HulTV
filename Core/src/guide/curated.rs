// Read only real airings on playable channels. A station ID can appear in
// several channel groups with different owners. Keep eligibility per pair.
use super::{
    Channel, GuideAiring, GuideStore, HashMap, HashSet, StationKey, Window, database_error,
    match_row,
};
use crate::programme_preferences::{Editorial, Subject};
use rusqlite::params;
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct Eligible<'a> {
    pub selected: HashSet<(u64, &'a str)>,
    pub unlabelled: HashSet<(u64, &'a str)>,
}

struct Match<'a> {
    row: GuideAiring,
    channels: Vec<&'a Channel>,
    cost: usize,
}

impl GuideStore {
    pub fn curated_window<'a>(
        &self,
        channels: &'a [Channel],
        from: i64,
        until: i64,
        editorial: &Editorial,
    ) -> Result<(Window<'a>, Eligible<'a>), &'static str> {
        self.collect_window(channels, from, until, editorial, &[])
    }
    pub fn collect_window<'a>(
        &self,
        channels: &'a [Channel],
        from: i64,
        until: i64,
        editorial: &Editorial,
        terms: &[String],
    ) -> Result<(Window<'a>, Eligible<'a>), &'static str> {
        let mut matches = BTreeMap::<(i64, u64), Match>::new();
        let mut cost = 0;
        let mut omitted = None::<i64>;
        let mut eligible = Eligible::default();
        let version = self.visit_curated_with_options(
            channels,
            from,
            until,
            editorial,
            !terms.is_empty(),
            false,
            terms,
            |channel, key, row, target, _| {
                let start: i64 = row.get(1).map_err(database_error)?;
                let stop = row.get(2).map_err(database_error)?;
                // Apply both limits after recognition. Keep earliest complete
                // airings irrespective of catalogue and feed iteration order.
                let id = row.get(0).map_err(database_error)?;
                if target.is_none() {
                    eligible.unlabelled.insert((id, channel.id.as_str()));
                }
                let entry = match matches.entry((start, id)) {
                    std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::btree_map::Entry::Vacant(e) => e.insert(Match {
                        row: GuideAiring {
                            id,
                            start,
                            stop,
                            station: key.clone(),
                            title: row.get(3).map_err(database_error)?,
                            subtitle: row.get(4).map_err(database_error)?,
                            description: row.get(5).map_err(database_error)?,
                            system: row.get(6).map_err(database_error)?,
                            event: row.get(7).map_err(database_error)?,
                            search_tags: row
                                .get::<_, Option<String>>(8)
                                .map_err(database_error)?
                                .unwrap_or_default(),
                        },
                        channels: Vec::new(),
                        cost: 0,
                    }),
                };
                if entry
                    .channels
                    .last()
                    .is_some_and(|last| last.id == channel.id)
                {
                    return Ok(());
                }
                entry.channels.push(channel);
                entry.cost += channel.programme_origins.len();
                cost += channel.programme_origins.len();
                while matches.len() > 8000 || (matches.len() > 1 && cost > 65536) {
                    let ((time, _), last) = matches.pop_last().unwrap();
                    cost -= last.cost;
                    omitted = Some(omitted.map_or(time, |prev| prev.min(time)));
                }

                Ok(())
            },
        )?;
        let mut bound = HashMap::<StationKey, Vec<&Channel>>::new();
        let mut airings = Vec::with_capacity(matches.len());
        for m in matches.into_values() {
            let list = bound.entry(m.row.station.clone()).or_default();
            for channel in m.channels {
                eligible.selected.insert((m.row.id, channel.id.as_str()));
                if !list.iter().any(|other| other.id == channel.id) {
                    list.push(channel)
                }
            }
            airings.push(m.row);
        }
        let refill_at = omitted.map(|time| {
            let first = airings
                .iter()
                .map(|r| r.stop.unwrap_or_else(|| r.start.saturating_add(1)))
                .min()
                .unwrap_or(from);
            time.max(first).max(from.saturating_add(1))
        });
        Ok((
            Window {
                version,
                airings,
                channels: bound,
                refill_at,
            },
            eligible,
        ))
    }
    // Statistics and the browser must see the same priority decisions. The
    // visitor receives all selected airings, before the browser's memory cap.
    pub(super) fn visit_curated<'a, 'e>(
        &self,
        channels: &'a [Channel],
        from: i64,
        until: i64,
        editorial: &'e Editorial,
        include_pairs: bool,
        visit: impl FnMut(
            &'a Channel,
            &StationKey,
            &rusqlite::Row<'_>,
            Option<&'e crate::programme_rules::Target>,
            bool,
        ) -> Result<(), &'static str>,
    ) -> Result<u64, &'static str> {
        self.visit_curated_with_options(
            channels,
            from,
            until,
            editorial,
            include_pairs,
            false,
            &[],
            visit,
        )
    }

    pub(super) fn visit_curated_with_options<'a, 'e>(
        &self,
        channels: &'a [Channel],
        from: i64,
        until: i64,
        editorial: &'e Editorial,
        include_pairs: bool,
        include_pack_hidden: bool,
        terms: &[String],
        mut visit: impl FnMut(
            &'a Channel,
            &StationKey,
            &rusqlite::Row<'_>,
            Option<&'e crate::programme_rules::Target>,
            bool,
        ) -> Result<(), &'static str>,
    ) -> Result<u64, &'static str> {
        if !(1..=86_400).contains(&until.saturating_sub(from)) {
            return Err("invalidGuideWindow");
        }
        let tx = self.0.unchecked_transaction().map_err(database_error)?;
        let version = self.version()?;
        let fixtures = super::fixture_index::candidates(&tx, from, until, terms)?;
        let sports = |c: &Channel| {
            let g = c.group.to_ascii_lowercase();
            let p = c.provider.to_ascii_lowercase();
            crate::fixtures::is_sports_label(&c.group)
                || crate::fixtures::is_sports_label(&c.provider)
                || g.contains("sport")
                || g.contains("deporte")
                || p.contains("sport")
        };
        let has_indexed_fixtures = fixtures.as_ref().is_some_and(|hits| !hits.stations.is_empty());
        let candidates: Vec<_> = channels
            .iter()
            .filter(|c| c.lines.iter().any(|line| !line.address.trim().is_empty()))
            .filter(|c| editorial.can_match_channel(c) || (include_pairs && (sports(c) || has_indexed_fixtures)))
            .collect();
        if candidates.is_empty() {
            return Ok(version);
        }
        let mut index = self.station_index(version)?;
        index.select_candidates(&tx, from, until, &candidates)?;
        let mut query = tx
            .prepare(
                "SELECT id,start,stop,title,subtitle,description,system,event,
            (SELECT tags FROM airing_search_tags WHERE airing=airings.id) FROM airings
            WHERE feed=?1 AND station=?2 AND start<?4 AND (stop>?3 OR start>=?3) ORDER BY start,id",
            )
            .map_err(database_error)?;
        let mut batch = editorial.batch();
        for channel in candidates {
            let mut keys = index.schedule_keys(channel);
            keys.retain(|k| index.available.as_ref().is_some_and(|set| set.contains(*k)));
            let rule_channel = editorial.can_match_channel(channel);
            let indexed_match = fixtures
                .as_ref()
                .is_some_and(|hits| keys.iter().any(|key| hits.stations.contains(*key)));
            let fixture_channel = include_pairs && (sports(channel) || indexed_match);
            if !rule_channel && fixtures.as_ref().is_some_and(|_| !indexed_match) {
                continue;
            }
            let mut covered = Vec::<(i64, i64)>::new();
            for (rank, key) in keys.iter().enumerate() {
                // A higher-priority source owns its entire published interval,
                // including non-selected shows. Lower sources fill only gaps.
                let previous = covered.len();
                let mut rows = query
                    .query(params![key.feed, key.station, from, until])
                    .map_err(database_error)?;
                while let Some(row) = rows.next().map_err(database_error)? {
                    let start: i64 = row.get(1).map_err(database_error)?;
                    let stop: Option<i64> = row.get(2).map_err(database_error)?;
                    let end = stop.unwrap_or_else(|| start.saturating_add(1));
                    if covered[..previous]
                        .iter()
                        .any(|&(a, b)| a < end && start < b)
                    {
                        continue;
                    }
                    if rank + 1 < keys.len() {
                        covered.push((start, end))
                    }
                    let fixture_candidate = fixture_channel && fixtures.as_ref()
                        .is_none_or(|hits| row.get::<_, u64>(0).is_ok_and(|id| hits.airings.contains(&id)));
                    if !rule_channel && !fixture_candidate {
                        continue;
                    }
                    let airing = match_row(&mut batch, row, 3)?;
                    let mut matched = false;
                    for o in &channel.programme_origins {
                        if !channel.has_live_line(o.slot) {
                            continue;
                        }
                        let subject = Subject {
                            slot: o.slot,
                            anchor: o.anchor.clone(),
                            title: airing.key().to_owned(),
                        };
                        if let Some((target, manual)) =
                            airing.match_station(&subject, o.folded_name(), o.station_group, true)
                        {
                            matched = true;
                            let allowed = if include_pack_hidden {
                                editorial.visible_ignoring_pack_hidden(
                                    &target.id,
                                    &channel.id,
                                    start,
                                    stop,
                                )
                            } else {
                                editorial.visible(&target.id, &channel.id, start, stop)
                            };
                            if allowed {
                                visit(channel, key, row, Some(target), manual)?;
                            }
                        }
                    }
                    if fixture_candidate
                        && !matched
                        && editorial.visible("", &channel.id, start, stop)
                        && [3, 4].into_iter().any(|col| {
                            row.get_ref(col)
                                .ok()
                                .and_then(|v| v.as_str().ok())
                                .is_some_and(crate::fixtures::bare_fixture)
                        })
                        && (terms.is_empty() || [3, 4, 8].into_iter().any(|col| {
                            row.get_ref(col).ok().and_then(|v| v.as_str().ok())
                                .is_some_and(|text| crate::fixtures::matches(text, "", terms))
                        }))
                    {
                        visit(channel, key, row, None, false)?;
                    }
                }
            }
        }
        self.retain_index(version, index);
        Ok(version)
    }
}
