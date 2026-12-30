mod curated;
mod horizon;
mod recent;
mod selection;
pub(crate) use curated::Eligible;
#[path = "guide_events.rs"]
mod events;
mod rule_usage;
pub(crate) use events::DiscoveryPlan;
#[path = "guide_history.rs"]
mod history;
pub(crate) use history::HistorySource;
#[cfg(test)]
pub(crate) use history::Observers;
#[path = "guide_management.rs"]
mod management;
pub(crate) use management::Change;
#[path = "guide_refresh.rs"]
mod refresh;
use crate::{
    catalog::Channel,
    xmltv::{self, Record},
};
pub(crate) use refresh::Validation;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    time::Duration,
};

const MAX_FEEDS: usize = 64;

struct StationSearch {
    version: u64,
    stations: Vec<(i64, u32)>,
    lookup: crate::lookup::Index,
}

pub(crate) struct GuideStore(
    pub(crate) Connection,
    std::cell::RefCell<Option<(u64, Index)>>,
    std::cell::RefCell<Option<StationSearch>>,
);

#[derive(Serialize)]
pub(crate) struct Feed {
    pub id: u32,
    pub name: String,
    pub namespace: String,
    pub revision: u64,
    pub airings: usize,
    pub skipped: usize,
    pub checked: Option<i64>,
    pub automatic: bool,
    pub enabled: bool,
    pub failed: bool,
    pub offset_minutes: i32,
}

#[derive(Serialize)]
pub(crate) struct FeedAccess {
    pub feed: Feed,
    pub etag: Option<String>,
    pub modified: Option<String>,
    pub credential_ref: String,
}

#[derive(Deserialize)]
pub(crate) struct ImportGuide {
    pub id: u32,
    pub name: String,
    pub namespace: String,
    pub credential_ref: String,
    pub expected_revision: u64,
    pub replacement_version: Option<u64>,
    pub file: String,
    pub validation: Validation,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct OwnerVersion {
    pub catalog: u64,
    pub guide: u64,
}

#[derive(Clone, Hash, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct StationKey {
    pub feed: u32,
    pub station: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Station {
    pub feed: u32,
    pub id: String,
    pub name: String,
    pub source: String,
    #[serde(skip)]
    namespace: String,
}

#[derive(Serialize)]
pub(crate) struct Binding {
    pub kind: &'static str,
    pub station: Option<Station>,
}

pub(crate) struct GuideAiring {
    pub id: u64,
    pub station: StationKey,
    pub start: i64,
    pub stop: Option<i64>,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub search_tags: String,
    pub system: Option<String>,
    pub event: Option<String>,
}

pub(crate) struct Window<'a> {
    pub version: u64,
    pub airings: Vec<GuideAiring>,
    pub channels: HashMap<StationKey, Vec<&'a Channel>>,
    pub refill_at: Option<i64>,
}

struct Index {
    disabled: HashSet<u32>,
    stations: HashMap<StationKey, Station>,
    matching: HashMap<(String, String), Vec<StationKey>>,
    by_id: HashMap<String, Vec<StationKey>>,
    by_name: HashMap<u128, Vec<StationKey>>,
    order: HashMap<u32, usize>,
    owners: HashMap<u32, HashSet<u32>>,
    available: Option<HashSet<StationKey>>,
    equivalent: HashMap<StationKey, StationKey>,
    manual: HashMap<String, StationKey>,
}

// History, frequency and event scans all select title, subtitle and description
// consecutively. Borrow the SQLite buffers until the next step instead of copying.
fn match_row<'row, 'a>(
    batch: &'row mut crate::programme_preferences::Batch<'a>,
    row: &'row rusqlite::Row<'_>,
    first: usize,
) -> Result<crate::programme_preferences::Airing<'row, 'a>, &'static str> {
    let text = |index: usize| {
        row.get_ref(index)
            .map_err(database_error)?
            .as_str()
            .map_err(|_| "guideUnavailable")
    };
    Ok(batch.prepare(text(first)?, text(first + 1)?, text(first + 2)?))
}

fn database_error(_: rusqlite::Error) -> &'static str {
    "guideUnavailable"
}

pub(crate) fn database_path(path: &str) -> String {
    if path == ":memory:" {
        path.to_owned()
    } else {
        format!("{path}.guide.sqlite")
    }
}

impl GuideStore {
    pub fn open(path: &str) -> Result<Self, &'static str> {
        let db = Connection::open(path).map_err(database_error)?;
        db.busy_timeout(Duration::from_secs(5))
            .map_err(database_error)?;
        db.execute_batch(
            if cfg!(all(target_os = "android", target_pointer_width = "32")) {
                "PRAGMA cache_size=-2048; PRAGMA mmap_size=0;"
            } else if cfg!(target_os = "android") {
                "PRAGMA cache_size=-8192; PRAGMA mmap_size=33554432;"
            } else {
                "PRAGMA cache_size=-16384; PRAGMA mmap_size=67108864;"
            },
        )
        .map_err(database_error)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             PRAGMA temp_store=MEMORY;
             CREATE TEMP TABLE IF NOT EXISTS guide_owners(feed INTEGER,slot INTEGER,PRIMARY KEY(feed,slot));
             CREATE TABLE IF NOT EXISTS guide_state (id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL);
             INSERT OR IGNORE INTO guide_state VALUES (1, 0);
             CREATE TABLE IF NOT EXISTS guide_meta(key TEXT PRIMARY KEY, value INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS guide_coverage_snapshot(
                id INTEGER PRIMARY KEY CHECK(id=1), checked INTEGER NOT NULL,
                live INTEGER NOT NULL, total INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS recent_channel_guide(
                cache_key BLOB PRIMARY KEY, version INTEGER NOT NULL,
                saved_at INTEGER NOT NULL, candidates TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS guide_station_layout(
                feed INTEGER PRIMARY KEY REFERENCES feeds(id) ON DELETE CASCADE, digest BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS feeds(
                id INTEGER PRIMARY KEY, name TEXT NOT NULL, namespace TEXT NOT NULL,
                credential_ref TEXT NOT NULL, revision INTEGER NOT NULL, airings INTEGER NOT NULL, skipped INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS guide_policy(feed INTEGER PRIMARY KEY,enabled INTEGER NOT NULL DEFAULT 1,position INTEGER NOT NULL);
             INSERT OR IGNORE INTO guide_policy(feed,position) SELECT id,id FROM feeds;
             CREATE TABLE IF NOT EXISTS guide_offsets(
                feed INTEGER PRIMARY KEY REFERENCES feeds(id) ON DELETE CASCADE,
                minutes INTEGER NOT NULL CHECK(minutes BETWEEN -1440 AND 1440));
             CREATE TABLE IF NOT EXISTS guide_activity(
                feed INTEGER PRIMARY KEY REFERENCES feeds(id) ON DELETE CASCADE,
                changed INTEGER, samples INTEGER NOT NULL, changes INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS guide_content(
                feed INTEGER PRIMARY KEY REFERENCES feeds(id) ON DELETE CASCADE,digest BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS guide_checks(
                feed INTEGER PRIMARY KEY REFERENCES feeds(id), checked INTEGER, etag TEXT, modified TEXT,
                automatic INTEGER NOT NULL DEFAULT 1, failed INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS observations(
                feed INTEGER NOT NULL REFERENCES feeds(id) ON DELETE CASCADE, station TEXT NOT NULL,
                slot INTEGER NOT NULL,anchor TEXT NOT NULL,target TEXT NOT NULL,start INTEGER NOT NULL,stop INTEGER NOT NULL,
                UNIQUE(feed,station,slot,anchor,target,start)
             );
             CREATE TABLE IF NOT EXISTS stations(
                feed INTEGER REFERENCES feeds(id) NOT NULL, station TEXT NOT NULL, name TEXT NOT NULL,
                PRIMARY KEY(feed, station)
             );
             CREATE TABLE IF NOT EXISTS station_aliases(
                feed INTEGER NOT NULL, station TEXT NOT NULL, name TEXT NOT NULL,
                PRIMARY KEY(feed, station, name),
                FOREIGN KEY(feed, station) REFERENCES stations(feed, station) ON DELETE CASCADE
             );
             CREATE TABLE IF NOT EXISTS airings(
                id INTEGER PRIMARY KEY, feed INTEGER REFERENCES feeds(id) NOT NULL, station TEXT NOT NULL,
                start INTEGER NOT NULL, stop INTEGER, title TEXT NOT NULL, subtitle TEXT NOT NULL,
                description TEXT NOT NULL, system TEXT, event TEXT
             );
             CREATE INDEX IF NOT EXISTS airings_station_start ON airings(feed, station, start, stop);
             CREATE INDEX IF NOT EXISTS airings_start ON airings(start,id,stop);
             CREATE TABLE IF NOT EXISTS airing_search_tags(
                airing INTEGER PRIMARY KEY REFERENCES airings(id) ON DELETE CASCADE, tags TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS bindings(anchor TEXT PRIMARY KEY, feed INTEGER NOT NULL, station TEXT NOT NULL);"
        ).map_err(database_error)?;
        Ok(Self(db, Default::default(), Default::default()))
    }

    pub(crate) fn clear_station_cache(&self) {
        self.1.borrow_mut().take();
        self.2.borrow_mut().take();
    }

    pub(crate) fn release_unused_pages(&self) {
        let _ = self.0.execute_batch("PRAGMA shrink_memory;");
    }

    pub(crate) fn has_starts(&self, from: i64, until: i64) -> Result<bool, &'static str> {
        self.0
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM airings WHERE start>=?1 AND start<?2)",
                params![from, until],
                |row| row.get(0),
            )
            .map_err(database_error)
    }

    pub fn version(&self) -> Result<u64, &'static str> {
        self.0
            .query_row("SELECT version FROM guide_state WHERE id=1", [], |row| {
                row.get(0)
            })
            .map_err(database_error)
    }

    pub fn feeds(&self) -> Result<Vec<Feed>, &'static str> {
        let mut statement = self
            .0
            .prepare("SELECT id,name,namespace,revision,airings,skipped,checked,COALESCE(automatic,1),COALESCE(failed,0),enabled,COALESCE((SELECT minutes FROM guide_offsets WHERE feed=id),0) FROM feeds JOIN guide_policy ON guide_policy.feed=id LEFT JOIN guide_checks ON guide_checks.feed=id ORDER BY position")
            .map_err(database_error)?;
        statement
            .query_map([], decode_feed)
            .map_err(database_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(database_error)
    }

    pub fn access(&self, id: u32) -> Result<Option<FeedAccess>, &'static str> {
        self.0.query_row(
            "SELECT id,name,namespace,revision,airings,skipped,checked,COALESCE(automatic,1),COALESCE(failed,0),enabled,COALESCE((SELECT minutes FROM guide_offsets WHERE feed=id),0),credential_ref,etag,modified,
            EXISTS(SELECT 1 FROM stations WHERE feed=?1) AND EXISTS(SELECT 1 FROM airings WHERE feed=?1) FROM feeds JOIN guide_policy ON guide_policy.feed=id LEFT JOIN guide_checks ON guide_checks.feed=id WHERE id=?1", [id],
            |row| {
                let valid: bool = row.get(14)?;
                Ok(FeedAccess { feed: decode_feed(row)?, credential_ref: row.get(11)?,
                    etag: if valid { row.get(12)? } else { None },
                    modified: if valid { row.get(13)? } else { None } })
            },
        ).optional().map_err(database_error)
    }

    pub(crate) fn reuse_staged(
        &self,
        update: &ImportGuide,
        now: i64,
    ) -> Result<bool, &'static str> {
        Ok(self.access(update.id)?.is_some_and(|access| {
            let feed = access.feed;
            let checked = update.validation.checked;
            update.replacement_version.is_none()
                && feed.enabled
                && feed.automatic
                && feed.revision == update.expected_revision
                && access.credential_ref == update.credential_ref
                && feed.name == update.name
                && feed.namespace == update.namespace
                && checked >= feed.checked.unwrap_or(0)
                && (0..900).contains(&now.saturating_sub(checked))
        }))
    }
    #[cfg(test)]
    pub fn import(&mut self, update: ImportGuide) -> Result<Feed, &'static str> {
        self.import_checked(update, || false)
    }

    #[cfg(test)]
    pub fn import_checked(
        &mut self,
        update: ImportGuide,
        cancelled: impl Fn() -> bool,
    ) -> Result<Feed, &'static str> {
        self.publish(update, None, cancelled)
    }

    #[cfg(test)]
    pub fn publish(
        &mut self,
        update: ImportGuide,
        observers: Option<&Observers>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Feed, &'static str> {
        self.publish_from(update, HistorySource::Provided(observers), cancelled)
    }

    pub fn publish_from(
        &mut self,
        update: ImportGuide,
        history_source: HistorySource<'_>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Feed, &'static str> {
        if cancelled() {
            return Err("guideCancelled");
        }
        if update.id == 0
            || update.name.trim().is_empty()
            || update.name.chars().count() > 120
            || update.namespace.chars().count() > 120
            || update.credential_ref.is_empty()
        {
            return Err("invalidGuideSource");
        }
        let digest = xmltv::file_digest(Path::new(&update.file), &cancelled)?;
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(database_error)?;
        let old: Option<u64> = tx
            .query_row(
                "SELECT revision FROM feeds WHERE id=?1",
                [update.id],
                |row| row.get(0),
            )
            .optional()
            .map_err(database_error)?;
        if old.unwrap_or(0) != update.expected_revision {
            return Err("staleGuideSource");
        }
        // Only a dated network validation may preserve a live window. An
        // explicit undated import remains an unconditional replacement.
        if old.is_some() && update.replacement_version.is_none() && update.validation.checked > 0 {
            let repeated: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM feeds f JOIN guide_content g ON g.feed=f.id
                 WHERE f.id=?1 AND g.digest=?2 AND f.name=?3 AND f.namespace=?4 AND f.credential_ref=?5
                 AND EXISTS(SELECT 1 FROM stations WHERE feed=?1)
                 AND EXISTS(SELECT 1 FROM airings WHERE feed=?1))",
                params![update.id,digest,update.name.trim(),update.namespace.trim(),update.credential_ref],
                |row|row.get(0)).map_err(database_error)?;
            if repeated {
                tx.execute(
                    "UPDATE feeds SET revision=revision+1 WHERE id=?1",
                    [update.id],
                )
                .map_err(database_error)?;
                tx.execute(
                    "UPDATE guide_checks SET checked=?2,etag=?3,modified=?4,failed=0 WHERE feed=?1",
                    params![
                        update.id,
                        update.validation.checked,
                        update.validation.etag,
                        update.validation.modified
                    ],
                )
                .map_err(database_error)?;
                horizon::record(&tx, update.id, update.validation.checked, false)?;
                let feed = tx.query_row(
                    "SELECT id,name,namespace,revision,airings,skipped,checked,automatic,failed,enabled,COALESCE((SELECT minutes FROM guide_offsets WHERE feed=id),0)
                     FROM feeds JOIN guide_policy p ON p.feed=id JOIN guide_checks c ON c.feed=id WHERE id=?1",
                    [update.id],decode_feed).map_err(database_error)?;
                if cancelled() {
                    return Err("guideCancelled");
                }
                tx.commit().map_err(database_error)?;
                return Ok(feed);
            }
        }
        let count: usize = tx
            .query_row("SELECT COUNT(*) FROM feeds", [], |row| row.get(0))
            .map_err(database_error)?;
        if old.is_none() && count >= MAX_FEEDS {
            return Err("guideLimit");
        }
        if old.is_none() {
            if update.replacement_version.is_some()
                || tx
                    .execute(
                        "INSERT OR IGNORE INTO guide_policy(feed,position) VALUES(?1,?1)",
                        [update.id],
                    )
                    .map_err(database_error)?
                    == 0
            {
                return Err("staleGuideSource");
            }
        } else if let Some(version) = update.replacement_version {
            let current: u64 = tx
                .query_row("SELECT version FROM guide_state", [], |r| r.get(0))
                .map_err(database_error)?;
            if version != current {
                return Err("staleGuideSource");
            }
            tx.execute("DELETE FROM observations WHERE feed=?1", [update.id])
                .map_err(database_error)?;
            // A different endpoint cannot inherit old manually selected XMLTV IDs.
            tx.execute("UPDATE bindings SET station='' WHERE feed=?1", [update.id])
                .map_err(database_error)?;
        }
        // Keep completed candidates until the incoming schedule is known.
        // The immediate transaction isolates the row-ID boundary from other writers.
        let archive = if old.is_some() && update.replacement_version.is_none() {
            tx.execute(
                "DELETE FROM airings WHERE feed=?1 AND (stop IS NULL OR stop>?2 OR start<?3)",
                params![
                    update.id,
                    update.validation.checked,
                    history::cutoff(update.validation.checked)
                ],
            )
            .map_err(database_error)?;
            if tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM airings WHERE feed=?1)",
                    [update.id],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(database_error)?
            {
                let last: i64 = tx
                    .query_row("SELECT MAX(id) FROM airings", [], |r| r.get(0))
                    .map_err(database_error)?;
                Some((last, Index::read(&tx)?))
            } else {
                None
            }
        } else {
            tx.execute("DELETE FROM airings WHERE feed=?1", [update.id])
                .map_err(database_error)?;
            None
        };
        let offset_minutes = Self::offset(&tx, update.id)?;
        let shift = i64::from(offset_minutes) * 60;
        // Upgrade old databases only on a changed download, within the
        // writer transaction. Opening the player never rewrites an existing index.
        let legacy: bool = tx
            .query_row(
                "SELECT count(*)=1 FROM pragma_index_info('airings_start')",
                [],
                |row| row.get(0),
            )
            .map_err(database_error)?;
        if legacy {
            tx.execute_batch(
                "DROP INDEX airings_start;
                CREATE INDEX airings_start ON airings(start,id,stop);",
            )
            .map_err(database_error)?;
        }
        let legacy_station_idx: bool = tx
            .query_row(
                "SELECT count(*)=3 FROM pragma_index_info('airings_station_start')",
                [],
                |row| row.get(0),
            )
            .map_err(database_error)?;
        if legacy_station_idx {
            tx.execute_batch(
                "DROP INDEX airings_station_start;
                CREATE INDEX airings_station_start ON airings(feed, station, start, stop);",
            )
            .map_err(database_error)?;
        }
        let mut feed = Feed {
            offset_minutes,
            enabled: tx
                .query_row(
                    "SELECT enabled FROM guide_policy WHERE feed=?1",
                    [update.id],
                    |r| r.get(0),
                )
                .map_err(database_error)?,
            id: update.id,
            name: update.name.trim().to_owned(),
            namespace: update.namespace.trim().to_owned(),
            revision: update.expected_revision + 1,
            airings: 0,
            skipped: 0,
            checked: Some(update.validation.checked),
            automatic: true,
            failed: false,
        };
        tx.execute(
            "INSERT INTO feeds VALUES (?1,?2,?3,?4,?5,0,0) ON CONFLICT(id) DO UPDATE SET
             name=excluded.name, namespace=excluded.namespace, credential_ref=excluded.credential_ref, revision=excluded.revision",
            params![feed.id, feed.name, feed.namespace, update.credential_ref, feed.revision],
        ).map_err(database_error)?;
        tx.execute("DELETE FROM stations WHERE feed=?1", [feed.id])
            .map_err(database_error)?;
        let mut imported_max_duration: i64 = 0;
        let summary = {
            let mut station = tx
                .prepare("INSERT INTO stations VALUES (?1,?2,?3)")
                .map_err(database_error)?;
            let mut alias = tx
                .prepare("INSERT INTO station_aliases VALUES (?1,?2,?3)")
                .map_err(database_error)?;
            let mut airing = tx.prepare(
                "INSERT INTO airings(feed,station,start,stop,title,subtitle,description,system,event) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)"
            ).map_err(database_error)?;
            let mut tags = tx
                .prepare("INSERT INTO airing_search_tags(airing,tags) VALUES (?1,?2)")
                .map_err(database_error)?;
            xmltv::read_file(Path::new(&update.file), |record| {
                if cancelled() {
                    return Err("guideCancelled");
                }
                match record {
                    Record::Station { id, name, aliases } => {
                        station.execute(params![feed.id, id, name]).map_err(
                            |error| match error {
                                rusqlite::Error::SqliteFailure(failure, _)
                                    if failure.code == rusqlite::ErrorCode::ConstraintViolation =>
                                {
                                    "invalidGuide"
                                }
                                _ => "guideUnavailable",
                            },
                        )?;
                        for label in aliases {
                            alias
                                .execute(params![feed.id, id, label])
                                .map_err(database_error)?;
                        }
                    }
                    Record::Airing(row) => {
                        if let Some(stop) = row.stop {
                            imported_max_duration =
                                imported_max_duration.max(stop.saturating_sub(row.start));
                        }
                        let (system, event) = row.event.unzip();
                        airing
                            .execute(params![
                                feed.id,
                                row.station,
                                row.start + shift,
                                row.stop.map(|end| end + shift),
                                row.title,
                                row.subtitle,
                                row.description,
                                system,
                                event
                            ])
                            .map_err(database_error)?;
                        if !row.search_tags.is_empty() {
                            tags.execute(params![tx.last_insert_rowid(), row.search_tags])
                                .map_err(database_error)?;
                        }
                    }
                }
                Ok(())
            })?
        };
        tx.execute(
            "INSERT INTO guide_meta VALUES('max_duration', ?1)
             ON CONFLICT(key) DO UPDATE SET value=MAX(value, excluded.value)",
            [imported_max_duration],
        )
        .map_err(database_error)?;
        if let Some((last, index)) = archive {
            history::archive(&tx, feed.id, last, &index, history_source, &cancelled)?;
            tx.execute(
                "DELETE FROM airings WHERE feed=?1 AND id<=?2",
                params![feed.id, last],
            )
            .map_err(database_error)?;
        }
        tx.execute(
            "DELETE FROM observations WHERE feed=?1 AND start<?2",
            params![feed.id, history::cutoff(update.validation.checked)],
        )
        .map_err(database_error)?;
        feed.airings = summary.airings;
        feed.skipped = summary.skipped;
        tx.execute(
            "INSERT OR IGNORE INTO stations SELECT DISTINCT feed,station,station FROM airings WHERE feed=?1", [feed.id],
        ).map_err(database_error)?;
        let station_count: usize = tx
            .query_row(
                "SELECT COUNT(*) FROM stations WHERE feed=?1",
                [feed.id],
                |row| row.get(0),
            )
            .map_err(database_error)?;
        if station_count > 20_000 {
            return Err("guideLimit");
        }
        recent::update_station_layout(
            &tx,
            feed.id,
            &feed.name,
            &feed.namespace,
            update.replacement_version.is_some(),
        )?;
        tx.execute(
            "UPDATE airings AS a SET stop=(SELECT MIN(start) FROM airings
             WHERE feed=a.feed AND station=a.station AND start>a.start) WHERE feed=?1 AND stop IS NULL",
            [feed.id],
        ).map_err(database_error)?;
        tx.execute(
            "UPDATE feeds SET airings=?2,skipped=?3 WHERE id=?1",
            params![feed.id, feed.airings, feed.skipped],
        )
        .map_err(database_error)?;
        // A new row for the same time supersedes any historical classification.
        tx.execute("DELETE FROM observations WHERE feed=?1 AND EXISTS(
            SELECT 1 FROM airings a WHERE a.feed=observations.feed AND a.station=observations.station AND a.start=observations.start
        )",[feed.id]).map_err(database_error)?;
        tx.execute("UPDATE guide_state SET version=version+1 WHERE id=1", [])
            .map_err(database_error)?;
        tx.execute(
            "INSERT OR REPLACE INTO guide_content VALUES(?1,?2)",
            params![feed.id, digest],
        )
        .map_err(database_error)?;
        horizon::record(&tx, feed.id, update.validation.checked, true)?;
        feed.automatic = tx.query_row("INSERT INTO guide_checks(feed,checked,etag,modified) VALUES (?1,?2,?3,?4)
            ON CONFLICT(feed) DO UPDATE SET checked=excluded.checked,etag=excluded.etag,modified=excluded.modified,failed=0
            RETURNING automatic",params![feed.id,update.validation.checked,update.validation.etag,update.validation.modified],|row|row.get(0)).map_err(database_error)?;
        if cancelled() {
            return Err("guideCancelled");
        }
        tx.commit().map_err(database_error)?;
        Ok(feed)
    }

    pub fn binding(&self, channel: &Channel) -> Result<Binding, &'static str> {
        let _tx = self.0.unchecked_transaction().map_err(database_error)?;
        let version = self.version()?;
        let index = self.station_index(version)?;
        let (kind, candidate) = index.resolve(channel);
        let station = candidate.and_then(|key| index.stations.get(key)).cloned();
        self.retain_index(version, index);
        Ok(Binding { kind, station })
    }

    pub fn stations(
        &self,
        text: &str,
        feed: Option<u32>,
        offset: usize,
    ) -> Result<Vec<Station>, &'static str> {
        let tx = self.0.unchecked_transaction().map_err(database_error)?;
        if text.trim().is_empty() {
            let mut stmt = tx.prepare_cached(
                "SELECT s.feed,s.station,s.name,f.name,f.namespace FROM stations s JOIN feeds f ON f.id=s.feed
                 JOIN guide_policy p ON p.feed=s.feed WHERE p.enabled=1 AND (?1 IS NULL OR s.feed=?1)
                 ORDER BY p.position,s.name,s.station LIMIT 101 OFFSET ?2"
            ).map_err(database_error)?;
            return stmt
                .query_map(params![feed, offset], decode_station)
                .map_err(database_error)?
                .collect::<rusqlite::Result<_>>()
                .map_err(database_error);
        }
        let version = self.version()?;
        let mut cache = self.2.borrow_mut();
        // Materialize only the requested page. Across large guides keep row IDs
        // per relevance tier, never a second copy of every station and source.
        let mut hits: [Vec<i64>; crate::lookup::TIERS] = Default::default();
        let mut collect = |index: &StationSearch| {
            for (out, ids) in hits.iter_mut().zip(index.lookup.ranked(text, false)) {
                let remaining = offset.saturating_add(101).saturating_sub(out.len());
                out.extend(
                    ids.into_iter()
                        .map(|i| index.stations[i])
                        .filter(|&(_, source)| feed.is_none_or(|id| id == source))
                        .take(remaining)
                        .map(|(row, _)| row),
                );
            }
        };
        if let Some(index) = cache.as_ref().filter(|s| s.version == version) {
            collect(index);
        } else {
            *cache = None;
            let mut stmt = tx
                .prepare(
                    "SELECT s.rowid,s.feed,s.name||char(0)||s.station||char(0)||
                    COALESCE((SELECT group_concat(a.name,char(0)) FROM station_aliases a
                              WHERE a.feed=s.feed AND a.station=s.station),'')
                 FROM stations s JOIN guide_policy p ON p.feed=s.feed
                 WHERE p.enabled=1 ORDER BY p.position,s.name,s.station",
                )
                .map_err(database_error)?;
            let mut rows = stmt.query([]).map_err(database_error)?;
            let mut chunked = false;
            loop {
                let mut stations = Vec::new();
                let mut labels = Vec::new();
                let mut bytes = 0;
                let mut done = false;
                while stations.len() < 20_000 && bytes < 4 * 1024 * 1024 {
                    let Some(row) = rows.next().map_err(database_error)? else {
                        done = true;
                        break;
                    };
                    stations.push((
                        row.get(0).map_err(database_error)?,
                        row.get(1).map_err(database_error)?,
                    ));
                    let label: String = row.get(2).map_err(database_error)?;
                    bytes += label.len();
                    labels.push(label);
                }
                let index = StationSearch {
                    version,
                    stations,
                    lookup: crate::lookup::Index::new(labels.into_iter()),
                };
                collect(&index);
                if done {
                    if !chunked {
                        *cache = Some(index);
                    }
                    break;
                }
                chunked = true;
            }
        }
        let mut read = tx.prepare_cached(
            "SELECT s.feed,s.station,s.name,f.name,f.namespace FROM stations s JOIN feeds f ON f.id=s.feed
             WHERE s.rowid=?1"
        ).map_err(database_error)?;
        hits.into_iter()
            .flatten()
            .skip(offset)
            .take(101)
            .map(|id| read.query_row([id], decode_station).map_err(database_error))
            .collect()
    }

    pub fn bind(
        &mut self,
        channel: &Channel,
        station: Option<StationKey>,
        expected: Option<u64>,
    ) -> Result<(), &'static str> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(database_error)?;
        if let Some(version) = expected {
            let current: u64 = tx
                .query_row("SELECT version FROM guide_state", [], |r| r.get(0))
                .map_err(database_error)?;
            if version != current {
                return Err("staleGuideSource");
            }
        }
        if let Some(station) = &station {
            let exists = tx
                .query_row(
                    "SELECT 1 FROM stations JOIN guide_policy USING(feed) WHERE enabled=1 AND feed=?1 AND station=?2",
                    params![station.feed, station.station],
                    |_| Ok(()),
                )
                .optional()
                .map_err(database_error)?
                .is_some();
            if !exists {
                return Err("guideStationUnavailable");
            }
        }
        tx.execute("DELETE FROM bindings WHERE anchor=?1", [&channel.id])
            .map_err(database_error)?;
        for anchor in &channel.anchors {
            tx.execute("DELETE FROM bindings WHERE anchor=?1", [anchor])
                .map_err(database_error)?;
        }
        let target_anchor = if channel.id.starts_with("rule:") {
            Some(channel.id.as_str())
        } else {
            channel.anchors.first().map(String::as_str)
        };
        if let (Some(anchor), Some(station)) = (target_anchor, station) {
            tx.execute(
                "INSERT INTO bindings VALUES (?1,?2,?3)",
                params![anchor, station.feed, station.station],
            )
            .map_err(database_error)?;
        }
        tx.execute("UPDATE guide_state SET version=version+1 WHERE id=1", [])
            .map_err(database_error)?;
        recent::invalidate_layout(&tx)?;
        tx.commit().map_err(database_error)
    }

    pub fn window<'a>(
        &self,
        channels: &'a [Channel],
        from: i64,
        until: i64,
    ) -> Result<Window<'a>, &'static str> {
        if !(1..=86_400).contains(&until.saturating_sub(from)) {
            return Err("invalidGuideWindow");
        }
        let tx = self.0.unchecked_transaction().map_err(database_error)?;
        let version = tx
            .query_row("SELECT version FROM guide_state WHERE id=1", [], |row| {
                row.get(0)
            })
            .map_err(database_error)?;
        let mut index = self.station_index(version)?;
        let candidates: Vec<_> = channels
            .iter()
            .filter(|c| c.lines.iter().any(|line| !line.address.trim().is_empty()))
            .collect();
        index.select_candidates(&tx, from, until, &candidates)?;
        let mut bound = HashMap::<StationKey, Vec<&Channel>>::new();
        for channel in candidates {
            if let (_, Some(key)) = index.resolve(channel) {
                bound.entry(key.clone()).or_default().push(channel);
            }
        }
        self.retain_index(version, index);
        // Charge fan-out before expanding a station into individual choices.
        // Keep a single airing intact even when it exceeds the soft budget.
        let costs: HashMap<_, usize> = bound
            .iter()
            .map(|(station, channels)| {
                (
                    station,
                    channels.iter().map(|c| c.programme_origins.len()).sum(),
                )
            })
            .collect();
        let mut remaining = 65_536usize;
        let mut airings = Vec::new();
        let mut refill_at = None;
        if !bound.is_empty() {
            // Seek directly for a single station. For the full directory the
            // time index rejects expired rows without reading their text blobs.
            let mut query = tx.prepare_cached(if bound.len() == 1 {
                "SELECT id,feed,station,start,stop,title,subtitle,description,system,event,
                 (SELECT tags FROM airing_search_tags WHERE airing=airings.id) FROM airings
                 WHERE feed=?3 AND station=?4 AND start<?2 AND (stop>?1 OR start>=?1) ORDER BY start,id"
            } else {
                "SELECT id,feed,station,start,stop,title,subtitle,description,system,event,
                 (SELECT tags FROM airing_search_tags WHERE airing=airings.id) FROM airings
                 WHERE start<?2 AND (stop>?1 OR start>=?1) ORDER BY start,id"
            }).map_err(database_error)?;
            let mut rows = if bound.len() == 1 {
                let key = bound.keys().next().unwrap();
                query.query(params![from, until, key.feed, key.station])
            } else {
                query.query(params![from, until])
            }
            .map_err(database_error)?;
            while let Some(row) = rows.next().map_err(database_error)? {
                let station = StationKey {
                    feed: row.get(1).map_err(database_error)?,
                    station: row.get(2).map_err(database_error)?,
                };
                let Some(&cost) = costs.get(&station) else {
                    continue;
                };
                let start: i64 = row.get(3).map_err(database_error)?;
                if airings.len() == 8_000 || (!airings.is_empty() && cost > remaining) {
                    let available = airings
                        .iter()
                        .map(|a: &GuideAiring| a.stop.unwrap_or_else(|| a.start.saturating_add(1)))
                        .min()
                        .unwrap();
                    refill_at = Some(start.max(available).max(from.saturating_add(1)));
                    break;
                }
                remaining = remaining.saturating_sub(cost);
                airings.push(GuideAiring {
                    id: row.get(0).map_err(database_error)?,
                    station,
                    start,
                    stop: row.get(4).map_err(database_error)?,
                    title: row.get(5).map_err(database_error)?,
                    subtitle: row.get(6).map_err(database_error)?,
                    description: row.get(7).map_err(database_error)?,
                    system: row.get(8).map_err(database_error)?,
                    event: row.get(9).map_err(database_error)?,
                    search_tags: row
                        .get::<_, Option<String>>(10)
                        .map_err(database_error)?
                        .unwrap_or_default(),
                });
            }
        }
        tx.commit().map_err(database_error)?;
        Ok(Window {
            version,
            airings,
            channels: bound,
            refill_at,
        })
    }
}

impl Index {
    fn read(db: &Connection) -> Result<Self, &'static str> {
        let disabled: HashSet<u32> = db
            .prepare(
                "SELECT feed FROM guide_policy WHERE enabled=0 AND feed IN (SELECT id FROM feeds)",
            )
            .map_err(database_error)?
            .query_map([], |r| r.get(0))
            .map_err(database_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(database_error)?;
        let mut stations = HashMap::new();
        let mut matching = HashMap::<(String, String), Vec<StationKey>>::new();
        let mut by_id = HashMap::<String, Vec<StationKey>>::new();
        let mut by_name = HashMap::<u128, Vec<StationKey>>::new();
        let mut order = HashMap::new();
        let mut query = db
            .prepare(
                "SELECT s.feed,s.station,s.name,f.name,f.namespace FROM stations s
             JOIN feeds f ON s.feed=f.id
             LEFT JOIN guide_policy gp ON gp.feed=f.id
             ORDER BY COALESCE(gp.position, f.id), f.id, s.station",
            )
            .map_err(database_error)?;
        for station in query
            .query_map([], decode_station)
            .map_err(database_error)?
        {
            let station = station.map_err(database_error)?;
            let key = StationKey {
                feed: station.feed,
                station: station.id.clone(),
            };
            if !station.namespace.is_empty() {
                matching
                    .entry((station.namespace.clone(), station.id.clone()))
                    .or_default()
                    .push(key.clone());
            }
            if !disabled.contains(&station.feed) {
                let rank = order.len();
                order.entry(station.feed).or_insert(rank);
                if station.namespace.is_empty() {
                    by_id
                        .entry(station.id.to_ascii_lowercase())
                        .or_default()
                        .push(key.clone());
                }
                let folded = crate::normalization::fold(&station.name);
                if folded.chars().any(char::is_alphabetic) {
                    // Some XMLTV exports append the region to both the ID and
                    // Chinese display label. Do not remove edition/time-shift tags.
                    if let Some(label) = folded.strip_suffix(".tw")
                        && station.id.ends_with(".tw")
                        && label.chars().any(|c| ('一'..='鿿').contains(&c))
                    {
                        by_name
                            .entry(crate::builtin::station_group(label))
                            .or_default()
                            .push(key.clone());
                    }
                    by_name
                        .entry(crate::builtin::station_group(&folded))
                        .or_default()
                        .push(key.clone());
                }
            }
            stations.insert(key, station);
        }
        let mut aliases = db
            .prepare("SELECT feed,station,name FROM station_aliases")
            .map_err(database_error)?;
        let mut rows = aliases.query([]).map_err(database_error)?;
        while let Some(row) = rows.next().map_err(database_error)? {
            let key = StationKey {
                feed: row.get(0).map_err(database_error)?,
                station: row.get(1).map_err(database_error)?,
            };
            if disabled.contains(&key.feed) || !stations.contains_key(&key) {
                continue;
            }
            let label =
                crate::normalization::fold(&row.get::<_, String>(2).map_err(database_error)?);
            if label.chars().any(char::is_alphabetic) {
                by_name
                    .entry(crate::builtin::station_group(&label))
                    .or_default()
                    .push(key);
            }
        }
        // Simulcast comparison expects each feed's candidate IDs to be contiguous.
        for keys in by_name.values_mut().filter(|v| v.len() > 1) {
            keys.sort_unstable_by(|a, b| (a.feed, &a.station).cmp(&(b.feed, &b.station)));
            keys.dedup();
        }
        let mut query = db
            .prepare("SELECT anchor,feed,station FROM bindings")
            .map_err(database_error)?;
        let manual = query
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    StationKey {
                        feed: row.get(1)?,
                        station: row.get(2)?,
                    },
                ))
            })
            .map_err(database_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(database_error)?;
        Ok(Self {
            disabled,
            stations,
            matching,
            by_id,
            by_name,
            order,
            owners: selection::owners(db)?,
            available: None,
            equivalent: HashMap::new(),
            manual,
        })
    }

    fn resolve(&self, channel: &Channel) -> (&'static str, Option<&StationKey>) {
        if let Some(key) = self.manual.get(&channel.id) {
            if self.disabled.contains(&key.feed) {
                return ("suspended", None);
            }
            if key.station.is_empty() {
                return ("review", None);
            }
            return if self.stations.contains_key(key) {
                ("manual", Some(key))
            } else {
                ("missing", None)
            };
        }
        let manual: HashSet<_> = channel
            .anchors
            .iter()
            .filter_map(|anchor| self.manual.get(anchor))
            .collect();
        if manual.len() > 1 {
            return ("ambiguous", None);
        }
        if let Some(key) = manual.into_iter().next() {
            if self.disabled.contains(&key.feed) {
                return ("suspended", None);
            }
            if key.station.is_empty() {
                return ("review", None);
            }
            return if self.stations.contains_key(key) {
                ("manual", Some(key))
            } else {
                ("missing", None)
            };
        }
        self.automatic(channel)
    }
}

fn decode_feed(row: &rusqlite::Row<'_>) -> rusqlite::Result<Feed> {
    Ok(Feed {
        id: row.get(0)?,
        name: row.get(1)?,
        namespace: row.get(2)?,
        revision: row.get(3)?,
        airings: row.get(4)?,
        skipped: row.get(5)?,
        checked: row.get(6)?,
        automatic: row.get(7)?,
        failed: row.get(8)?,
        enabled: row.get(9)?,
        offset_minutes: row.get(10)?,
    })
}

fn decode_station(row: &rusqlite::Row<'_>) -> rusqlite::Result<Station> {
    let id: String = row.get(1)?;
    let name: String = row.get(2)?;
    Ok(Station {
        feed: row.get(0)?,
        name: if name.is_empty() { id.clone() } else { name },
        id,
        source: row.get(3)?,
        namespace: row.get(4)?,
    })
}

fn max_airing_duration(db: &Connection) -> Result<i64, &'static str> {
    if let Some(cached) = db
        .query_row(
            "SELECT value FROM guide_meta WHERE key='max_duration'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(database_error)?
    {
        return Ok(cached.max(0));
    }
    // Computed once on legacy databases using the airings_start(start,id,stop) covering index.
    let computed: i64 = db
        .query_row(
            "SELECT COALESCE(MAX(stop - start), 0) FROM airings WHERE stop IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .map_err(database_error)?;
    let bounded = computed.max(0);
    let _ = db.execute(
        "INSERT OR REPLACE INTO guide_meta VALUES('max_duration', ?1)",
        [bounded],
    );
    Ok(bounded)
}

pub(super) fn live_stations(
    db: &Connection,
    now: i64,
) -> Result<HashSet<StationKey>, &'static str> {
    let min_start = now.saturating_sub(max_airing_duration(db)?);
    let mut query = db
        .prepare_cached(
            "SELECT DISTINCT feed, station FROM airings
             WHERE start >= ?1 AND start <= ?2 AND stop > ?2",
        )
        .map_err(database_error)?;
    let rows = query
        .query_map(params![min_start, now], |row| {
            Ok(StationKey {
                feed: row.get(0)?,
                station: row.get(1)?,
            })
        })
        .map_err(database_error)?;
    rows.collect::<rusqlite::Result<HashSet<_>>>()
        .map_err(database_error)
}

pub(super) fn window_stations(
    db: &Connection,
    from: i64,
    until: i64,
) -> Result<HashSet<StationKey>, &'static str> {
    let min_start = from.saturating_sub(max_airing_duration(db)?);
    let mut query = db
        .prepare_cached(
            "SELECT DISTINCT feed, station FROM airings
             WHERE start >= ?1 AND start < ?2 AND (start >= ?3 OR stop > ?3)",
        )
        .map_err(database_error)?;
    let rows = query
        .query_map(params![min_start, until, from], |row| {
            Ok(StationKey {
                feed: row.get(0)?,
                station: row.get(1)?,
            })
        })
        .map_err(database_error)?;
    rows.collect::<rusqlite::Result<HashSet<_>>>()
        .map_err(database_error)
}
