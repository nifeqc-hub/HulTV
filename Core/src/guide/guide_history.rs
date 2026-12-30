// Only completed observations survive a guide replacement. They are never playback candidates.
use super::{Index, StationKey, database_error};
use crate::{
    catalog::{Catalog, Channel, ProgrammeOrigin},
    programme_preferences::{Editorial, Subject},
};
use rusqlite::{Connection, OpenFlags, params};
use std::collections::HashMap;

pub(crate) struct Observers {
    pub channels: Vec<Channel>,
    pub editorial: Editorial,
}

impl Observers {
    pub fn read(path: &str) -> Result<Option<Self>, &'static str> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(database_error)?;
        let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
        let db = Catalog(conn);
        let _snapshot = db.0.unchecked_transaction().map_err(database_error)?;
        let editorial = Editorial::read(&db)?;
        if editorial.targets.is_empty() {
            return Ok(None);
        }
        let channels = db
            .project_merged(
                db.rule_packs().map_err(database_error)?,
                &crate::display::Display {
                    language: None,
                    show_adult: true,
                },
            )
            .map_err(database_error)?;
        Ok(Some(Self {
            channels,
            editorial,
        }))
    }
}

pub(crate) enum HistorySource<'a> {
    Catalog(&'a str),
    #[cfg(test)]
    Provided(Option<&'a Observers>),
}

pub(super) fn cutoff(now: i64) -> i64 {
    now.saturating_sub(366 * 86400)
}

pub(super) fn archive(
    tx: &Connection,
    feed: u32,
    last: i64,
    index: &Index,
    source: HistorySource<'_>,
    cancelled: &impl Fn() -> bool,
) -> Result<(), &'static str> {
    let mut stmt = tx
        .prepare(
            "SELECT station,start,stop,title,subtitle,description FROM airings AS old
         WHERE old.feed=?1 AND old.id<=?2 AND NOT EXISTS (
            SELECT 1 FROM airings AS incoming WHERE incoming.feed=old.feed
            AND incoming.station=old.station AND incoming.start=old.start AND incoming.id>?2)
         ORDER BY old.start DESC, old.id",
        )
        .map_err(database_error)?;
    let mut rows = stmt.query(params![feed, last]).map_err(database_error)?;
    let Some(first) = rows.next().map_err(database_error)? else {
        return Ok(());
    };
    if cancelled() {
        return Err("guideCancelled");
    }
    // Compile the independent reader only when a completed airing disappeared.
    let owned;
    let observers = match source {
        HistorySource::Catalog(path) => {
            owned = Observers::read(path)?;
            owned.as_ref()
        }
        #[cfg(test)]
        HistorySource::Provided(value) => value,
    };
    let Some(observers) = observers else {
        return Ok(());
    };
    let mut origins: HashMap<&str, Vec<&ProgrammeOrigin>> = HashMap::new();
    for channel in &observers.channels {
        if let (_, Some(key)) = index.resolve(channel)
            && key.feed == feed
        {
            origins.entry(&key.station).or_default().extend(
                channel
                    .programme_origins
                    .iter()
                    .filter(|o| channel.has_live_line(o.slot))
                    .map(AsRef::as_ref),
            );
        }
    }
    if origins.is_empty() {
        return Ok(());
    }
    let mut insert=tx.prepare("INSERT OR REPLACE INTO observations(feed,station,slot,anchor,target,start,stop) VALUES(?,?,?,?,?,?,?)").map_err(database_error)?;
    let mut n = 0;
    let mut batch = observers.editorial.batch();
    let mut current = Some(first);
    while let Some(row) = current {
        if cancelled() {
            return Err("guideCancelled");
        }
        let station: String = row.get(0).map_err(database_error)?;
        let Some(list) = origins.get(station.as_str()) else {
            current = rows.next().map_err(database_error)?;
            continue;
        };
        let start: i64 = row.get(1).map_err(database_error)?;
        let stop: i64 = row.get(2).map_err(database_error)?;
        let airing = super::match_row(&mut batch, row, 3)?;
        for origin in list {
            if let Some(id) = airing.target_id_ref(
                origin.slot,
                &origin.anchor,
                airing.key(),
                origin.folded_name(),
            ) {
                insert
                    .execute(params![
                        feed,
                        station,
                        origin.slot,
                        origin.anchor,
                        id,
                        start,
                        stop
                    ])
                    .map_err(database_error)?;
                n += 1;
                if n >= 32768 {
                    break;
                }
            }
        }
        if n >= 32768 {
            break;
        }
        current = rows.next().map_err(database_error)?;
    }
    tx.execute("DELETE FROM observations WHERE rowid IN (SELECT rowid FROM observations WHERE feed=?1 ORDER BY start DESC,rowid DESC LIMIT -1 OFFSET 32768)",[feed]).map_err(database_error)?;
    Ok(())
}

pub fn prior(
    tx: &Connection,
    key: &StationKey,
    subject: &Subject,
    target: &str,
    now: i64,
) -> Result<Vec<(i64, i64)>, &'static str> {
    let mut stmt=tx.prepare("SELECT start,stop FROM observations WHERE feed=?1 AND station=?2 AND slot=?3 AND anchor=?4 AND target=?5 AND start>=?6 AND stop<=?7 ORDER BY start DESC LIMIT 257").map_err(database_error)?;
    stmt.query_map(
        params![
            key.feed,
            key.station,
            subject.slot,
            subject.anchor,
            target,
            now.saturating_sub(366 * 86400),
            now
        ],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .map_err(database_error)?
    .collect::<rusqlite::Result<_>>()
    .map_err(database_error)
}

#[cfg(test)]
impl super::GuideStore {
    pub fn observation_keys(&self) -> Vec<(String, u32, i64)> {
        self.0
            .prepare("SELECT station,slot,start FROM observations")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}
