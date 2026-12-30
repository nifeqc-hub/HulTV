// All intervals are half-open UTC seconds. Missing data is not a cancellation.
use super::{GuideStore, Index, StationKey, database_error};
use crate::{catalog::Channel, guide_policy::HORIZON};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

pub(super) fn record(
    db: &Connection,
    id: u32,
    checked: i64,
    changed: bool,
) -> Result<(), &'static str> {
    if checked <= 0 {
        return Ok(());
    }
    db.execute("INSERT INTO guide_activity(feed,changed,samples,changes) VALUES(?1,CASE WHEN ?3 THEN ?2 END,1,?3)
        ON CONFLICT(feed) DO UPDATE SET changed=COALESCE(excluded.changed,changed),
        samples=min(samples+1,16),changes=((changes<<1)|?3)&65535",
        params![id,checked,changed]).map_err(database_error)?;
    Ok(())
}

#[derive(Default, serde::Serialize)]
struct Coverage {
    stations: usize,
    live: usize,
    covered_seconds: i64,
    gaps: usize,
    first_gap: Option<i64>,
    last_end: Option<i64>,
}

impl GuideStore {
    pub fn last_start(&self) -> Result<Option<i64>, &'static str> {
        self.0
            .query_row("SELECT MAX(start) FROM airings", [], |r| r.get(0))
            .map_err(database_error)
    }

    // Only a requested diagnostic reads all bound stations. No hourly all-guide scan.
    pub fn coverage(&self, channels: &[Channel], now: i64) -> Result<Value, &'static str> {
        let end = now.checked_add(HORIZON).ok_or("invalidWindow")?;
        let tx = self.0.unchecked_transaction().map_err(database_error)?;
        let index = Index::in_window(&tx, now, end)?;
        let mut seen = HashSet::new();
        let mut coverage = BTreeMap::<u32, Coverage>::new();
        let mut query = tx.prepare("SELECT start,stop FROM airings WHERE feed=?1 AND station=?2 AND start<?4 AND stop>?3 ORDER BY start").map_err(database_error)?;
        for channel in channels {
            let Some(key) = index.resolve(channel).1 else {
                continue;
            };
            if !seen.insert(key) {
                continue;
            }
            let stats = coverage.entry(key.feed).or_default();
            stats.stations += 1;
            let mut cursor = now;
            let mut rows = query
                .query(params![key.feed, key.station, now, end])
                .map_err(database_error)?;
            while let Some(row) = rows.next().map_err(database_error)? {
                let start: i64 = row.get(0).map_err(database_error)?;
                let stop = row.get::<_, i64>(1).map_err(database_error)?.min(end);
                if stop <= cursor || stop <= start {
                    continue;
                }
                if cursor == now && start <= now {
                    stats.live += 1
                }
                if start > cursor {
                    stats.gap(cursor)
                }
                stats.covered_seconds += stop - start.max(cursor);
                cursor = stop;
                stats.last_end = Some(stats.last_end.unwrap_or(stop).max(stop));
            }
            if cursor < end {
                stats.gap(cursor)
            }
        }
        let mut feeds = Vec::new();
        for feed in self.feeds()? {
            let (changed, samples, changes) = tx
                .query_row(
                    "SELECT changed,COALESCE(samples,0),COALESCE(changes,0)
                FROM feeds LEFT JOIN guide_activity ON feed=id WHERE id=?1",
                    [feed.id],
                    |r| {
                        Ok((
                            r.get::<_, Option<i64>>(0)?,
                            r.get::<_, u32>(1)?,
                            r.get::<_, u32>(2)?,
                        ))
                    },
                )
                .map_err(database_error)?;
            feeds.push(json!({"feed":feed.id,"checked":feed.checked,"changed":changed,"samples":samples,
                "changes":changes.count_ones(),"coverage":coverage.remove(&feed.id).unwrap_or_default()}));
        }
        Ok(json!({"from":now,"until":end,"feeds":feeds}))
    }

    // Demand is one watched channel. Start with in-progress airings, then the next
    // starts. A dense station may exceed the warm budget; foreground reads stay complete.
    pub fn nearby_titles(&self, channel: &Channel, now: i64) -> Result<Vec<String>, &'static str> {
        let until = now.checked_add(HORIZON).ok_or("invalidWindow")?;
        let tx = self.0.unchecked_transaction().map_err(database_error)?;
        let (version, index) = self.channel_index(channel, now, until)?;
        let key = index.resolve(channel).1.cloned();
        self.retain_index(version, index);
        let Some(StationKey { feed, station }) = key else {
            return Ok(Vec::new());
        };
        let mut q=tx.prepare("SELECT title FROM airings WHERE feed=?1 AND station=?2 AND start<?4
            AND (stop>?3 OR start>=?3) AND length(CAST(title AS BLOB))<=512 ORDER BY start,id LIMIT 512").map_err(database_error)?;
        q.query_map(params![feed, station, now, until], |r| r.get(0))
            .map_err(database_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(database_error)
    }
}
impl Coverage {
    fn gap(&mut self, at: i64) {
        self.gaps += 1;
        self.first_gap = Some(self.first_gap.unwrap_or(at).min(at));
    }
}
