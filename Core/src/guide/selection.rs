use super::{Channel, Connection, GuideStore, HashMap, HashSet, Index, StationKey, database_error};
use serde_json::{Value, json};

type Owners = HashMap<u32, HashSet<u32>>;

pub(super) fn owners(db: &Connection) -> Result<Owners, &'static str> {
    let mut result = Owners::new();
    let mut q = db
        .prepare("SELECT feed,slot FROM guide_owners")
        .map_err(database_error)?;
    let mut rows = q.query([]).map_err(database_error)?;
    while let Some(row) = rows.next().map_err(database_error)? {
        result
            .entry(row.get(0).map_err(database_error)?)
            .or_default()
            .insert(row.get(1).map_err(database_error)?);
    }
    Ok(result)
}

impl crate::Core {
    // The hosts resolve private subscription metadata. Never infer ownership
    // from display names, URLs or coincidentally equal XMLTV station numbers.
    pub(crate) fn guide_owners(
        &mut self,
        pairs: Vec<(u32, String)>,
        version: Option<super::OwnerVersion>,
    ) -> Result<Value, &'static str> {
        self.open_guide()?;
        if let Some(version) = version
            && (version.catalog != self.catalog_version
                || version.guide != self.guide.as_ref().unwrap().version()?)
        {
            return Err("staleGuideSource");
        }
        let mut next = Owners::new();
        let slots: HashMap<String, u32> = self
            .catalog
            .sources()
            .map_err(database_error)?
            .into_iter()
            .map(|s| (s.instance, s.slot))
            .collect();
        for (feed, instance) in pairs {
            if !instance.is_empty()
                && let Some(&slot) = slots.get(&instance)
            {
                next.entry(feed).or_default().insert(slot);
            }
        }
        let db = &mut self.guide.as_mut().unwrap().0;
        if next != owners(db)? {
            let tx = db.transaction().map_err(database_error)?;
            tx.execute("DELETE FROM guide_owners", [])
                .map_err(database_error)?;
            for (feed, slots) in next {
                for slot in slots {
                    tx.execute("INSERT INTO guide_owners VALUES(?1,?2)", [feed, slot])
                        .map_err(database_error)?;
                }
            }
            tx.commit().map_err(database_error)?;
            self.guide_page = None;
            self.mark_programmes_changed();
        }
        Ok(json!({}))
    }
}

impl GuideStore {
    // Call within the reader's SQLite snapshot. Only station metadata is
    // reusable. Ownership is connection-local and can change without a write.
    pub(super) fn station_index(&self, version: u64) -> Result<Index, &'static str> {
        match self.1.take() {
            Some((v, mut index)) if v == version => {
                index.owners = owners(&self.0)?;
                Ok(index)
            }
            _ => Index::read(&self.0),
        }
    }

    pub(super) fn retain_index(&self, version: u64, mut index: Index) {
        if index.stations.len() <= 20_000 {
            index.available = None;
            index.equivalent.clear();
            self.1.replace(Some((version, index)));
        }
    }

    pub(super) fn channel_index(
        &self,
        channel: &Channel,
        from: i64,
        until: i64,
    ) -> Result<(u64, Index), &'static str> {
        let version = self.version()?;
        let mut index = self.station_index(version)?;
        index.select_candidates(&self.0, from, until, &[channel])?;
        Ok((version, index))
    }
}

impl Index {
    pub(super) fn in_window(db: &Connection, from: i64, until: i64) -> Result<Self, &'static str> {
        Self::for_channels(db, from, until, None)
    }
    pub(super) fn for_channels(
        db: &Connection,
        from: i64,
        until: i64,
        interested: Option<&HashSet<u128>>,
    ) -> Result<Self, &'static str> {
        let mut index = Self::read(db)?;
        let mut q = db
            .prepare(
                "SELECT feed,station FROM stations s WHERE EXISTS(
            SELECT 1 FROM airings a WHERE a.feed=s.feed AND a.station=s.station
                AND a.start<?2 AND (a.stop>?1 OR a.start>=?1))",
            )
            .map_err(database_error)?;
        index.available = Some(
            q.query_map([from, until], |r| {
                Ok(StationKey {
                    feed: r.get(0)?,
                    station: r.get(1)?,
                })
            })
            .map_err(database_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(database_error)?,
        );
        index.resolve_equivalent(db, from, until, interested)?;
        Ok(index)
    }

    // A curated scan only needs stations reachable by one of its eligible
    // channels. Include explicit IDs and manual bindings even when names differ.
    pub(super) fn select_candidates(
        &mut self,
        db: &Connection,
        from: i64,
        until: i64,
        candidates: &[&Channel],
    ) -> Result<(), &'static str> {
        self.equivalent.clear();
        let mut keys = HashSet::<&StationKey>::new();
        let mut groups = HashSet::new();
        for channel in candidates {
            for anchor in std::iter::once(&channel.id).chain(channel.anchors.iter()) {
                keys.extend(self.manual.get(anchor));
            }
            for pair in &channel.guide_keys {
                keys.extend(self.matching.get(pair).into_iter().flatten());
            }
            keys.extend(self.shared_guide_stations(channel));
            for id in &channel.guide_ids {
                keys.extend(self.by_id.get(id).into_iter().flatten());
            }
            for origin in &channel.programme_origins {
                if groups.insert(origin.station_group) {
                    keys.extend(
                        self.by_name
                            .get(&origin.station_group)
                            .into_iter()
                            .flatten(),
                    );
                }
            }
        }
        let mut available = HashSet::new();
        if candidates.len() == 1 {
            let min_start = from.saturating_sub(super::max_airing_duration(db)?);
            let mut query = db
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM airings WHERE feed=?1 AND station=?2
                     AND start>=?3 AND start<?4 AND (start>=?5 OR stop>?5))",
                )
                .map_err(database_error)?;
            for key in keys {
                if !self.disabled.contains(&key.feed)
                    && query
                        .query_row(
                            rusqlite::params![key.feed, key.station, min_start, until, from],
                            |row| row.get(0),
                        )
                        .map_err(database_error)?
                {
                    available.insert(key.clone());
                }
            }
        } else {
            let active = super::window_stations(db, from, until)?;
            for key in keys {
                if !self.disabled.contains(&key.feed) && active.contains(key) {
                    available.insert(key.clone());
                }
            }
        }
        self.available = Some(available);
        self.resolve_equivalent(db, from, until, Some(&groups))
    }

    fn resolve_equivalent(
        &mut self,
        db: &Connection,
        from: i64,
        until: i64,
        interested: Option<&HashSet<u128>>,
    ) -> Result<(), &'static str> {
        // Some XMLTV providers assign multiple IDs to a simulcast. Compare the
        // full programme sequence at broadcast-minute precision (some providers
        // publish seconds, others truncate them). Always display original times.
        let mut rows = db
            .prepare_cached(
                "SELECT start/60,stop/60,title FROM airings
            WHERE feed=?1 AND station=?2 AND start<?4 AND (stop>?3 OR start>=?3)
            ORDER BY start,stop,title LIMIT 2049",
            )
            .map_err(database_error)?;
        let groups: Box<dyn Iterator<Item = &Vec<StationKey>> + '_> = match interested {
            Some(groups) => Box::new(groups.iter().filter_map(|name| self.by_name.get(name))),
            None => Box::new(self.by_name.values()),
        };
        for keys in groups {
            if keys.len() < 2 {
                continue;
            }
            for group in keys
                .chunk_by(|a, b| a.feed == b.feed)
                .filter(|g| g.len() > 1)
            {
                // Do not materialize unbounded guide content for a malicious
                // feed containing thousands of copies of one station name.
                if group.len() > 32 {
                    continue;
                }
                let mut schedules = HashMap::new();
                for key in group {
                    if !self.available.as_ref().unwrap().contains(key) {
                        continue;
                    }
                    let schedule = rows
                        .query_map(rusqlite::params![key.feed, key.station, from, until], |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, Option<i64>>(1)?,
                                r.get::<_, String>(2)?,
                            ))
                        })
                        .map_err(database_error)?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(database_error)?;
                    if schedule.len() <= 2048 && !schedule.is_empty() {
                        let first = schedules.entry(schedule).or_insert(key);
                        self.equivalent.insert(key.clone(), (*first).clone());
                    }
                }
            }
        }
        Ok(())
    }

    fn tier(&self, channel: &Channel, feed: u32) -> u8 {
        match self.owners.get(&feed) {
            Some(slots)
                if channel
                    .lines
                    .iter()
                    .any(|line| slots.contains(&line.source_slot)) =>
            {
                0
            }
            None => 1,
            Some(_) => 2,
        }
    }

    // A host can establish that two subscriptions explicitly advertise the
    // same XMLTV feed. Only those owners can use exact station IDs across scopes.
    pub(super) fn shared_guide_stations<'a>(
        &'a self,
        channel: &'a Channel,
    ) -> impl Iterator<Item = &'a StationKey> + 'a {
        self.owners
            .keys()
            .copied()
            .filter(move |&feed| self.tier(channel, feed) == 0)
            .flat_map(move |feed| {
                channel
                    .guide_keys
                    .iter()
                    .filter_map(move |(namespace, id)| {
                        let candidate = StationKey {
                            feed,
                            station: id.clone(),
                        };
                        self.stations
                            .get_key_value(&candidate)
                            .filter(|(_, station)| station.namespace != *namespace)
                            .map(|(key, _)| key)
                    })
            })
    }

    pub(super) fn automatic(&self, channel: &Channel) -> (&'static str, Option<&StationKey>) {
        let (status, keys) = self.ranked(channel);
        (status, keys.into_iter().next())
    }

    pub(super) fn schedule_keys(&self, channel: &Channel) -> Vec<&StationKey> {
        self.schedule_selection(channel).1
    }

    pub(super) fn schedule_selection(&self, channel: &Channel) -> (&'static str, Vec<&StationKey>) {
        if self.manual.contains_key(&channel.id)
            || channel.anchors.iter().any(|a| self.manual.contains_key(a))
        {
            let (kind, key) = self.resolve(channel);
            return (kind, key.into_iter().collect());
        }
        self.ranked(channel)
    }

    fn ranked(&self, channel: &Channel) -> (&'static str, Vec<&StationKey>) {
        let mut suspended = false;
        let mut choices = Vec::new();
        let mut add = |k: &StationKey, strength: u8| {
            if self.disabled.contains(&k.feed) {
                suspended = true;
                return;
            }
            let (key, _) = self.stations.get_key_value(k).unwrap();
            let no_data = self.available.as_ref().is_some_and(|set| !set.contains(k));
            let tier = self.tier(channel, k.feed);
            let scoped = strength == 0 && !self.owners.contains_key(&k.feed);
            // A declared namespace with multiple matching IDs remains ambiguous
            // unless the host can establish which feed belongs to this source.
            let rank = (
                no_data,
                tier,
                // Explicit IDs beat labels. Among independent name matches
                // respect the user's feed order, then pick the best alias.
                if tier == 1 { strength.min(2) } else { strength },
                if scoped { 0 } else { self.order[&k.feed] },
                strength,
            );
            choices.push((rank, key));
        };
        for key in channel
            .guide_keys
            .iter()
            .filter_map(|k| self.matching.get(k))
            .flatten()
        {
            add(key, 0)
        }
        for key in self.shared_guide_stations(channel) {
            add(key, 1)
        }
        for id in &channel.guide_ids {
            for k in self.by_id.get(id).into_iter().flatten() {
                if self.tier(channel, k.feed) != 0 && id.bytes().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                add(k, 1);
            }
        }
        let primary_label =
            crate::fingerprint::channel_label(&crate::normalization::fold(&channel.name));
        for origin in &channel.programme_origins {
            for k in self
                .by_name
                .get(&origin.station_group)
                .into_iter()
                .flatten()
            {
                let exact = self.stations[k].name.eq_ignore_ascii_case(&origin.name);
                // Prefer a match on the primary playlist label to an alias from
                // a backup line, even when both are valid channel identities.
                let primary = origin.name == channel.name;
                let same_label =
                    primary_label == crate::fingerprint::channel_label(origin.folded_name());
                add(
                    k,
                    if primary && exact {
                        2
                    } else if same_label && exact {
                        3
                    } else if exact {
                        4
                    } else {
                        5
                    },
                );
            }
        }
        choices.sort_unstable_by_key(|c| c.0);
        let mut ambiguous = false;
        let mut skipped = HashSet::new();
        let mut ranked = Vec::new();
        for group in choices.chunk_by(|a, b| a.0 == b.0) {
            let (rank, key) = group[0];
            if skipped.contains(&key.feed) {
                continue;
            }
            let same = |other: &StationKey| {
                other == key
                    || (rank.2 >= 2
                        && self
                            .equivalent
                            .get(key)
                            .is_some_and(|id| Some(id) == self.equivalent.get(other)))
            };
            if group.iter().any(|(_, other)| !same(other)) {
                if rank.2 == 0 && ranked.is_empty() {
                    return ("ambiguous", Vec::new());
                }
                ambiguous = true;
                skipped.insert(key.feed);
                continue;
            }
            skipped.insert(key.feed);
            ranked.push(
                group
                    .iter()
                    .map(|(_, k)| *k)
                    .min_by_key(|k| &k.station)
                    .unwrap(),
            );
        }
        (
            if !ranked.is_empty() {
                "automatic"
            } else if ambiguous {
                "ambiguous"
            } else if suspended {
                "suspended"
            } else {
                "unbound"
            },
            ranked,
        )
    }
}
