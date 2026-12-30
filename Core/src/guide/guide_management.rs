use super::{GuideStore, StationKey, database_error};
use crate::catalog::Channel;
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase")]
pub(crate) enum Change {
    Enable {
        enabled: bool,
    },
    Rename {
        name: String,
        offset_minutes: Option<i32>,
    },
    Move {
        up: bool,
    },
    TimeOffset {
        minutes: i32,
    },
    Delete,
}

impl GuideStore {
    pub(super) fn offset(db: &rusqlite::Connection, id: u32) -> Result<i32, &'static str> {
        db.query_row(
            "SELECT COALESCE((SELECT minutes FROM guide_offsets WHERE feed=?1),0)",
            [id],
            |r| r.get(0),
        )
        .map_err(database_error)
    }

    // Only opaque credential references cross the host / database boundary.
    pub fn register(
        &mut self,
        version: u64,
        items: Vec<(String, String)>,
    ) -> Result<(), &'static str> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(database_error)?;
        let count: usize = tx
            .query_row("SELECT count(*) FROM feeds", [], |r| r.get(0))
            .map_err(database_error)?;
        if count + items.len() > super::MAX_FEEDS {
            return Err("guideLimit");
        }
        if tx
            .execute(
                "UPDATE guide_state SET version=version+1 WHERE version=?1",
                [version],
            )
            .map_err(database_error)?
            != 1
        {
            return Err("staleGuideSource");
        }
        for (name, credential) in items {
            if name.trim().is_empty() || name.chars().count() > 120 || credential.is_empty() {
                return Err("invalidGuideSource");
            }
            let id: u32 = tx
                .query_row(
                    "SELECT coalesce(max(feed),0)+1 FROM guide_policy",
                    [],
                    |r| r.get(0),
                )
                .map_err(database_error)?;
            tx.execute(
                "INSERT INTO feeds VALUES(?1,?2,'',?3,1,0,0)",
                params![id, name.trim(), credential],
            )
            .map_err(database_error)?;
            tx.execute(
                "INSERT INTO guide_policy(feed,position) VALUES(?1,?1)",
                [id],
            )
            .map_err(database_error)?;
            tx.execute("INSERT INTO guide_checks(feed) VALUES(?1)", [id])
                .map_err(database_error)?;
        }
        super::recent::invalidate_layout(&tx)?;
        tx.commit().map_err(database_error)
    }

    pub fn report(&self, channels: &[Channel], now: i64) -> Result<Value, &'static str> {
        let tx = self.0.unchecked_transaction().map_err(database_error)?;
        let version = self.version()?;
        let mut index = self.station_index(version)?;
        let candidates: Vec<_> = channels
            .iter()
            .filter(|channel| {
                channel
                    .lines
                    .iter()
                    .any(|line| !line.address.trim().is_empty())
            })
            .collect();
        index.select_candidates(&tx, now, now.saturating_add(21600), &candidates)?;
        let mut counts = BTreeMap::new();
        let mut used = BTreeMap::new();
        let mut live = 0;
        let live_set = super::live_stations(&tx, now)?;
        for channel in &candidates {
            let (kind, keys) = index.schedule_selection(channel);
            *counts.entry(kind).or_insert(0usize) += 1;
            let mut affected = std::collections::HashSet::new();
            let mut current = false;
            for key in keys {
                affected.insert(key.feed);
                if !current && live_set.contains(key) {
                    current = true;
                    live += 1;
                }
            }
            for anchor in &channel.anchors {
                if let Some(station) = index.manual.get(anchor) {
                    affected.insert(station.feed);
                }
            }
            for k in &channel.guide_keys {
                for station in index.matching.get(k).into_iter().flatten() {
                    affected.insert(station.feed);
                }
            }
            for id in affected {
                *used.entry(id).or_insert(0usize) += 1;
            }
        }
        self.retain_index(version, index);
        let mut report = self.source_rows(version)?;
        report["counts"] = json!(counts);
        report["total"] = json!(candidates.len());
        report["live"] = json!(live);
        report["affected"] = json!(used);
        Ok(report)
    }

    pub fn source_list(&self) -> Result<Value, &'static str> {
        let _tx = self.0.unchecked_transaction().map_err(database_error)?;
        let mut list = self.source_rows(self.version()?)?;
        list["coverage_snapshot"] = self.coverage_snapshot()?.unwrap_or(Value::Null);
        Ok(list)
    }

    fn coverage_snapshot(&self) -> Result<Option<Value>, &'static str> {
        self.0
            .query_row("SELECT checked,live,total FROM guide_coverage_snapshot WHERE id=1", [], |row| {
                Ok(json!({"checked":row.get::<_,i64>(0)?,"live":row.get::<_,i64>(1)?,"total":row.get::<_,i64>(2)?}))
            })
            .optional()
            .map_err(database_error)
    }

    pub fn update_coverage_snapshot(
        &self,
        channels: &[Channel],
        now: i64,
    ) -> Result<Value, &'static str> {
        if let Some(snapshot) = self.coverage_snapshot()?
            && let Some(checked) = snapshot["checked"].as_i64()
            && checked <= now
            && checked.div_euclid(3600) == now.div_euclid(3600)
        {
            return Ok(snapshot);
        }
        let report = self.report(channels, now)?;
        let live = report["live"].as_i64().ok_or("guideUnavailable")?;
        let total = report["total"].as_i64().ok_or("guideUnavailable")?;
        self.0
            .execute(
                "INSERT OR REPLACE INTO guide_coverage_snapshot VALUES(1,?1,?2,?3)",
                params![now, live, total],
            )
            .map_err(database_error)?;
        Ok(json!({"checked":now,"live":live,"total":total}))
    }

    fn source_rows(&self, version: u64) -> Result<Value, &'static str> {
        let next = self
            .0
            .query_row(
                "SELECT COALESCE(MAX(feed),0)+1 FROM guide_policy",
                [],
                |r| r.get::<_, u32>(0),
            )
            .map_err(database_error)?;
        Ok(json!({"version":version,"next":next,"feeds":self.feeds()?}))
    }

    fn correct_time(
        tx: &rusqlite::Transaction<'_>,
        id: u32,
        minutes: i32,
    ) -> Result<(), &'static str> {
        if !(-1440..=1440).contains(&minutes) {
            return Err("invalidGuideSource");
        }
        let delta = (minutes - Self::offset(tx, id)?) * 60;
        if delta != 0 {
            tx.execute("INSERT INTO guide_offsets VALUES(?1,?2) ON CONFLICT(feed) DO UPDATE SET minutes=excluded.minutes",
                        params![id, minutes]).map_err(database_error)?;
            tx.execute(
                "UPDATE airings SET start=start+?2,stop=stop+?2 WHERE feed=?1",
                params![id, delta],
            )
            .map_err(database_error)?;
            // Past frequency samples used the old clock.
            tx.execute("DELETE FROM observations WHERE feed=?1", [id])
                .map_err(database_error)?;
        }
        Ok(())
    }

    pub fn change(&mut self, id: u32, version: u64, edit: Change) -> Result<(), &'static str> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(database_error)?;
        if tx.execute("UPDATE guide_state SET version=version+1 WHERE version=?1 AND EXISTS(SELECT 1 FROM feeds WHERE id=?2)",params![version,id]).map_err(database_error)?!=1{return Err("staleGuideSource");}
        match edit {
            Change::Enable { enabled } => {
                tx.execute(
                    "UPDATE guide_policy SET enabled=?2 WHERE feed=?1",
                    params![id, enabled],
                )
                .map_err(database_error)?;
            }
            Change::Rename {
                name,
                offset_minutes,
            } => {
                if let Some(minutes) = offset_minutes {
                    Self::correct_time(&tx, id, minutes)?;
                }
                if name.trim().is_empty() || name.chars().count() > 120 {
                    return Err("invalidGuideSource");
                }
                tx.execute(
                    "UPDATE feeds SET name=?2 WHERE id=?1",
                    params![id, name.trim()],
                )
                .map_err(database_error)?;
            }
            Change::TimeOffset { minutes } => Self::correct_time(&tx, id, minutes)?,
            Change::Move { up } => {
                let pos: i64 = tx
                    .query_row(
                        "SELECT position FROM guide_policy WHERE feed=?1",
                        [id],
                        |r| r.get(0),
                    )
                    .map_err(database_error)?;
                let sql = if up {
                    "SELECT MAX(position) FROM guide_policy JOIN feeds ON id=feed WHERE position<?1"
                } else {
                    "SELECT MIN(position) FROM guide_policy JOIN feeds ON id=feed WHERE position>?1"
                };
                let other: Option<i64> = tx
                    .query_row(sql, [pos], |r| r.get(0))
                    .map_err(database_error)?;
                let other = other.ok_or("invalidGuideSource")?;
                tx.execute("UPDATE guide_policy SET position=CASE position WHEN ?1 THEN ?2 ELSE ?1 END WHERE position IN (?1,?2)",params![pos,other]).map_err(database_error)?;
            }
            Change::Delete => {
                for sql in [
                    "DELETE FROM airings WHERE feed=?1",
                    "DELETE FROM stations WHERE feed=?1",
                    "DELETE FROM guide_checks WHERE feed=?1",
                    "DELETE FROM feeds WHERE id=?1",
                    "UPDATE guide_policy SET enabled=0 WHERE feed=?1",
                ] {
                    tx.execute(sql, [id]).map_err(database_error)?;
                }
            }
        }
        super::recent::invalidate_layout(&tx)?;
        tx.commit().map_err(database_error)
    }

    pub fn schedule(
        &self,
        channel: &Channel,
        preview: Option<StationKey>,
        from: i64,
        until: i64,
        now: i64,
    ) -> Result<Value, &'static str> {
        if !(1..=5 * 86400).contains(&until.saturating_sub(from)) {
            return Err("invalidGuideWindow");
        }
        let tx = self.0.unchecked_transaction().map_err(database_error)?;
        let compact = from == now;
        let (version, index, retain) = if preview.is_none() && !channel.adult {
            self.recent_channel_index(channel, from, until, compact)?
        } else {
            let (version, index) = self.channel_index(channel, from, until)?;
            (version, index, true)
        };
        let (kind, mut keys) = index.schedule_selection(channel);
        if let Some(key) = preview.as_ref() {
            if index.disabled.contains(&key.feed) || !index.stations.contains_key(key) {
                return Err("guideStationUnavailable");
            }
            keys = vec![key];
        }
        if keys.is_empty() {
            // A saved manual binding can outlive the imported station rows.
            // Retain its feed as a scoped refresh candidate for the player.
            let refresh_feed = if kind == "missing" {
                index
                    .manual
                    .get(&channel.id)
                    .or_else(|| {
                        channel
                            .anchors
                            .iter()
                            .find_map(|anchor| index.manual.get(anchor))
                    })
                    .map(|key| key.feed)
            } else {
                None
            };
            if retain {
                self.retain_index(version, index);
            }
            let _ = tx.commit();
            let mut schedule = json!({"kind":kind,"version":version,"rows":[]});
            if let Some(feed) = refresh_feed {
                schedule["refresh_feed"] = json!(feed);
            }
            return Ok(schedule);
        }

        // Merge only time ranges first. Fetch titles and descriptions only
        // for rows the caller will see (normally current and next).
        let mut times = tx
            .prepare_cached(
                "SELECT id,start,stop FROM airings WHERE feed=?1 AND station=?2
             AND start<?4 AND (stop>?3 OR start>=?3) ORDER BY start,id LIMIT 2001",
            )
            .map_err(database_error)?;
        let mut upcoming = tx
            .prepare_cached(
                "SELECT min(start) FROM airings WHERE feed=?1 AND station=?2 AND start>=?3",
            )
            .map_err(database_error)?;
        let mut entering = None::<i64>;
        let mut slots = Vec::<(i64, i64, Option<i64>, usize)>::new();
        for (rank, key) in keys.iter().enumerate() {
            let next: Option<i64> = upcoming
                .query_row(params![key.feed, key.station, until], |r| r.get(0))
                .map_err(database_error)?;
            entering = entering.into_iter().chain(next).min();
            let previous = slots.len();
            let mut cursor = 0;
            let mut covered_until = i64::MIN;
            let mut first_future = None;
            let mut records = times
                .query(params![key.feed, key.station, from, until])
                .map_err(database_error)?;
            while let Some(row) = records.next().map_err(database_error)? {
                let start: i64 = row.get(1).map_err(database_error)?;
                if first_future.is_some_and(|limit| start > limit) {
                    break;
                }
                let stop: Option<i64> = row.get(2).map_err(database_error)?;
                if compact && start == now && stop.is_none() {
                    continue;
                }
                // Sorted higher-priority intervals, including non-featured
                // programmes, own their whole slot just as in the curated view.
                while cursor < previous && slots[cursor].0 <= start {
                    let (a, _, b, _) = slots[cursor];
                    covered_until = covered_until.max(b.unwrap_or_else(|| a.saturating_add(1)));
                    cursor += 1;
                }
                if covered_until > start
                    || (cursor < previous
                        && slots[cursor].0 < stop.unwrap_or_else(|| start.saturating_add(1)))
                {
                    continue;
                }
                if compact && start > now {
                    first_future = Some(start);
                }
                slots.push((start, row.get(0).map_err(database_error)?, stop, rank));
            }
            if previous != 0 {
                slots.sort_unstable_by_key(|&(start, id, _, _)| (start, id));
            }
            slots.truncate(2001);
        }
        if compact && let Some(next) = slots.iter().find(|s| s.0 > now).map(|s| s.0) {
            slots.retain(|s| s.0 <= next);
        }
        let active = slots
            .iter()
            .find(|s| s.0 <= now && s.2.is_some_and(|end| end > now))
            .or_else(|| slots.iter().find(|s| s.0 > now))
            .or_else(|| slots.first());
        let station = index.stations[keys[active.map_or(0, |s| s.3)]].clone();
        if retain {
            self.retain_index(version, index);
        }

        let mut detail = tx
            .prepare_cached("SELECT title,subtitle,description FROM airings WHERE id=?1")
            .map_err(database_error)?;
        let mut rows = Vec::with_capacity(slots.len());
        for (start, id, stop, _) in slots {
            rows.push(
                detail
                    .query_row([id], |r| {
                        Ok(
                            json!({"id":id,"start":start,"stop":stop,"title":r.get::<_,String>(0)?,
                    "subtitle":r.get::<_,String>(1)?,"description":r.get::<_,String>(2)?,
                    "live":start<=now && stop.is_some_and(|end|now<end)}),
                        )
                    })
                    .map_err(database_error)?,
            );
        }
        let entering = entering.map(|t| {
            t.saturating_sub(until.saturating_sub(now))
                .saturating_add(1)
        });
        let wake_at = rows
            .iter()
            .flat_map(|row| [row["start"].as_i64(), row["stop"].as_i64()])
            .flatten()
            .chain(entering)
            .filter(|t| *t > now)
            .min();
        let truncated = rows.len() > 2000;
        rows.truncate(2000);
        let current: Vec<_> = rows.iter().filter(|r| r["live"] == true).collect();
        let next = rows.iter().find(|r| r["start"].as_i64().unwrap() > now);
        drop((times, upcoming, detail));
        // Optional cache publication cannot invalidate an already read schedule.
        let _ = tx.commit();
        Ok(
            json!({"kind":kind,"version":version,"station":station,"rows":rows,"truncated":truncated,"wake_at":wake_at,
             "current":if current.len()==1 {Some(current[0]["id"].clone())}else{None},"next":next.map(|r|&r["id"])}),
        )
    }
}

impl GuideStore {
    pub fn pattern(
        &self,
        channel: &Channel,
        choice: &crate::programmes::Choice,
        editorial: &crate::programme_preferences::Editorial,
        version: u64,
        now: i64,
    ) -> Result<Value, &'static str> {
        let target = &choice
            .recognition
            .as_ref()
            .ok_or("noProgrammeCorrection")?
            .target
            .id;
        let origin = channel
            .programme_origins
            .iter()
            .find(|o| o.slot == choice.source_slot && o.anchor == choice.anchor)
            .ok_or("staleProgramme")?;
        let tx = self.0.unchecked_transaction().map_err(database_error)?;
        if self.version()? != version {
            return Err("staleProgramme");
        }
        let (_, index) = self.channel_index(
            channel,
            choice.start,
            choice
                .stop
                .unwrap_or_else(|| choice.start.saturating_add(1)),
        )?;
        let key = index.resolve(channel).1.cloned();
        self.retain_index(version, index);
        let key = key.ok_or("staleProgramme")?;
        let mut stmt=tx.prepare("SELECT start,stop,title,subtitle,description FROM airings WHERE feed=?1 AND station=?2 AND start BETWEEN ?3 AND ?4 ORDER BY start DESC LIMIT 4097").map_err(database_error)?;
        let mut rows = stmt
            .query(params![
                key.feed,
                key.station,
                now.saturating_sub(366 * 86400),
                now.saturating_add(30 * 86400)
            ])
            .map_err(database_error)?;
        let mut starts = Vec::new();
        let mut subject = choice.subject();
        let mut scanned = 0;
        let mut batch = editorial.batch();
        while let Some(row) = rows.next().map_err(database_error)? {
            scanned += 1;
            if scanned > 4096 {
                break;
            }
            let start = row.get(0).map_err(database_error)?;
            let stop = row.get(1).map_err(database_error)?;
            let airing = super::match_row(&mut batch, row, 2)?;
            subject.title.clear();
            subject.title.push_str(airing.key());
            if airing.target_id(&subject, origin.folded_name()) == Some(target.as_str())
                && editorial
                    .library
                    .items
                    .get(target)
                    .and_then(|p| p.schedule.as_ref())
                    .is_none_or(|s| s.accepts(&channel.id, start, stop))
            {
                starts.push(start);
            }
        }
        let prior = super::history::prior(&tx, &key, &subject, target, now)?;
        let limited = prior.len() > 256;
        let schedule = editorial
            .library
            .items
            .get(target)
            .and_then(|p| p.schedule.as_ref());
        starts.extend(prior.into_iter().take(256).filter_map(|(start, stop)| {
            schedule
                .is_none_or(|s| s.accepts(&channel.id, start, Some(stop)))
                .then_some(start)
        }));
        starts.sort_unstable();
        starts.dedup();
        let mut result = crate::programme_frequency::infer(&starts, now);
        result["partial"] = json!(scanned > 4096 || limited);
        Ok(result)
    }
}
