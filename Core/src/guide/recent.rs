// Retain the matching inputs for recently requested playback summaries. The
// rolling schedule, tie detection and feed precedence still use current rows.
use super::{
    Channel, Connection, GuideStore, HashMap, HashSet, Index, Station, StationKey, database_error,
    selection,
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(super) fn invalidate_layout(db: &Connection) -> Result<(), &'static str> {
    db.execute(
        "INSERT INTO guide_meta VALUES('recent_station_layout',1)
         ON CONFLICT(key) DO UPDATE SET value=value+1",
        [],
    )
    .map_err(database_error)?;
    Ok(())
}

pub(super) fn update_station_layout(
    db: &Connection,
    feed: u32,
    name: &str,
    namespace: &str,
    replacing: bool,
) -> Result<(), &'static str> {
    let mut digest = Sha256::new();
    let mut add = |value: &str| {
        digest.update((value.len() as u64).to_le_bytes());
        digest.update(value.as_bytes());
    };
    add(name);
    add(namespace);
    let mut query = db
        .prepare_cached(
            "SELECT station,name,0 AS alias FROM stations WHERE feed=?1
         UNION ALL SELECT station,name,1 FROM station_aliases WHERE feed=?1
         ORDER BY station,alias,name",
        )
        .map_err(database_error)?;
    let mut rows = query.query([feed]).map_err(database_error)?;
    while let Some(row) = rows.next().map_err(database_error)? {
        add(if row.get::<_, bool>(2).map_err(database_error)? {
            "alias"
        } else {
            "station"
        });
        add(&row.get::<_, String>(0).map_err(database_error)?);
        add(&row.get::<_, String>(1).map_err(database_error)?);
    }
    let digest: [u8; 32] = digest.finalize().into();
    let changed = db
        .execute(
            "INSERT INTO guide_station_layout VALUES(?1,?2) ON CONFLICT(feed)
         DO UPDATE SET digest=excluded.digest WHERE digest<>excluded.digest",
            params![feed, digest.as_slice()],
        )
        .map_err(database_error)?;
    if changed != 0 || replacing {
        invalidate_layout(db)?;
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Candidates {
    stations: Vec<(StationKey, Station, String)>,
    matching: Vec<((String, String), Vec<StationKey>)>,
    by_id: Vec<(String, Vec<StationKey>)>,
    by_name: Vec<(u128, Vec<StationKey>)>,
    manual: HashMap<String, StationKey>,
    disabled: HashSet<u32>,
    order: HashMap<u32, usize>,
}

impl Candidates {
    fn capture(index: &Index, channel: &Channel) -> Self {
        let matching: Vec<_> = channel
            .guide_keys
            .iter()
            .filter_map(|key| Some((key.clone(), index.matching.get(key)?.clone())))
            .collect();
        let by_id: Vec<_> = channel
            .guide_ids
            .iter()
            .filter_map(|id| Some((id.clone(), index.by_id.get(id)?.clone())))
            .collect();
        let groups: HashSet<_> = channel
            .programme_origins
            .iter()
            .map(|origin| origin.station_group)
            .collect();
        let by_name: Vec<_> = groups
            .into_iter()
            .filter_map(|group| Some((group, index.by_name.get(&group)?.clone())))
            .collect();
        let manual: HashMap<_, _> = std::iter::once(&channel.id)
            .chain(&channel.anchors)
            .filter_map(|anchor| Some((anchor.clone(), index.manual.get(anchor)?.clone())))
            .collect();
        let keys: HashSet<_> = matching
            .iter()
            .flat_map(|(_, values)| values)
            .chain(by_id.iter().flat_map(|(_, values)| values))
            .chain(by_name.iter().flat_map(|(_, values)| values))
            .chain(manual.values())
            .chain(index.shared_guide_stations(channel))
            .collect();
        let stations = keys
            .into_iter()
            .filter_map(|key| {
                let station = index.stations.get(key)?;
                Some((key.clone(), station.clone(), station.namespace.clone()))
            })
            .collect();
        Self {
            stations,
            matching,
            by_id,
            by_name,
            manual,
            disabled: index.disabled.clone(),
            order: index.order.clone(),
        }
    }

    fn into_index(self, owners: HashMap<u32, HashSet<u32>>) -> Index {
        Index {
            stations: self
                .stations
                .into_iter()
                .map(|(key, mut station, namespace)| {
                    station.namespace = namespace;
                    (key, station)
                })
                .collect(),
            matching: self.matching.into_iter().collect(),
            by_id: self.by_id.into_iter().collect(),
            by_name: self.by_name.into_iter().collect(),
            manual: self.manual,
            disabled: self.disabled,
            order: self.order,
            owners,
            available: None,
            equivalent: HashMap::new(),
        }
    }
}

impl GuideStore {
    pub(super) fn recent_channel_index(
        &self,
        channel: &Channel,
        from: i64,
        until: i64,
        remember: bool,
    ) -> Result<(u64, Index, bool), &'static str> {
        let version = self.version()?;
        let layout: u64 = self.0.query_row(
            "SELECT COALESCE((SELECT value FROM guide_meta WHERE key='recent_station_layout'),0)",
            [], |row| row.get(0),
        ).map_err(database_error)?;
        let owners = selection::owners(&self.0)?;
        let mut scope: Vec<_> = owners
            .iter()
            .map(|(&feed, slots)| {
                let mut slots: Vec<_> = slots.iter().copied().collect();
                slots.sort_unstable();
                (feed, slots)
            })
            .collect();
        scope.sort_unstable();
        let origins: Vec<_> = channel
            .programme_origins
            .iter()
            .map(|origin| {
                (
                    origin.slot,
                    &origin.name,
                    origin.folded_name(),
                    origin.station_group,
                )
            })
            .collect();
        let line_slots: Vec<_> = channel.lines.iter().map(|line| line.source_slot).collect();
        let Ok(input) = serde_json::to_string(&(
            2,
            &channel.id,
            &channel.name,
            &channel.anchors,
            &channel.guide_keys,
            &channel.guide_ids,
            origins,
            line_slots,
            scope,
        )) else {
            let (version, index) = self.channel_index(channel, from, until)?;
            return Ok((version, index, true));
        };
        let key = crate::fingerprint::digest(b'G', &input);
        let payload = self
            .0
            .query_row(
                "SELECT saved_at,candidates FROM recent_channel_guide WHERE cache_key=?1 AND version=?2",
                params![key.as_slice(), layout],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        if let Some((saved_at, text)) = payload
            && let Ok(cached) = serde_json::from_str::<Candidates>(&text)
        {
            let mut index = cached.into_index(owners);
            index.select_candidates(&self.0, from, until, &[channel])?;
            if remember && from.saturating_sub(saved_at) >= 6 * 3600 {
                let _ = self.0.execute(
                    "UPDATE recent_channel_guide SET saved_at=?2 WHERE cache_key=?1",
                    params![key.as_slice(), from],
                );
            }
            return Ok((version, index, false));
        }

        let index = self.station_index(version)?;
        if remember
            && let Ok(payload) = serde_json::to_string(&Candidates::capture(&index, channel))
            && payload.len() <= 96 * 1024
            && self
                .0
                .execute(
                    "INSERT OR REPLACE INTO recent_channel_guide VALUES(?1,?2,?3,?4)",
                    params![key.as_slice(), layout, from, payload],
                )
                .is_ok()
        {
            let _ = self.0.execute(
                "DELETE FROM recent_channel_guide WHERE cache_key IN
                 (SELECT cache_key FROM recent_channel_guide ORDER BY saved_at DESC,rowid DESC LIMIT -1 OFFSET 128)",
                [],
            );
        }
        let mut index = index;
        index.select_candidates(&self.0, from, until, &[channel])?;
        Ok((version, index, true))
    }
}
