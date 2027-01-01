use super::{Connection, GuideStore, HashSet, StationKey, database_error};
use rusqlite::{OptionalExtension, Statement, TransactionBehavior, params};
use std::sync::{LazyLock, Mutex};

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS fixture_postings(
    gram INTEGER NOT NULL, airing INTEGER NOT NULL REFERENCES airings(id) ON DELETE CASCADE,
    PRIMARY KEY(gram, airing)) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS fixture_postings_airing ON fixture_postings(airing);";
const INSERT: &str = "INSERT OR IGNORE INTO fixture_postings VALUES (?1,?2)";
const MARKER: &str = "fixture_postings_v2";

pub(super) fn open(db: &Connection) -> Result<(), &'static str> {
    db.execute_batch(SCHEMA).map_err(database_error)?;
    db.execute(
        "INSERT OR IGNORE INTO guide_meta SELECT ?1,-1 WHERE NOT EXISTS(SELECT 1 FROM airings)",
        [MARKER],
    )
    .map_err(database_error)?;
    Ok(())
}

fn cursor(db: &Connection) -> Result<Option<i64>, rusqlite::Error> {
    db.query_row("SELECT value FROM guide_meta WHERE key=?1", [MARKER], |row| {
        row.get(0)
    })
    .optional()
}

fn bigrams(text: &str) -> impl Iterator<Item = u64> + '_ {
    text.chars()
        .zip(text.chars().skip(1))
        .map(|(a, b)| (u64::from(a as u32) << 21) | u64::from(b as u32))
}

pub(super) fn writer(db: &Connection) -> rusqlite::Result<Statement<'_>> {
    db.prepare(INSERT)
}

pub(super) fn insert(
    writer: &mut Statement<'_>,
    id: i64,
    title: &str,
    subtitle: &str,
    tags: &str,
) -> rusqlite::Result<()> {
    if ![title, subtitle].into_iter().any(crate::fixtures::bare_fixture) {
        return Ok(());
    }
    let mut grams = HashSet::new();
    for text in [title, subtitle, tags] {
        let folded = crate::normalization::fold(text);
        grams.extend(bigrams(&folded));
    }
    for gram in grams {
        writer.execute(params![gram, id])?;
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Candidates {
    pub airings: HashSet<u64>,
    pub stations: HashSet<StationKey>,
}

// Each accepted term must contain both boundary bigrams in one airing.
// This lookup is a superset. Opponent boundaries are checked after routing.
pub(super) fn candidates(
    db: &Connection,
    from: i64,
    until: i64,
    terms: &[String],
) -> Result<Option<Candidates>, &'static str> {
    if terms.is_empty()
        || terms.iter().any(|term| term.chars().count() < 2)
        || cursor(db).map_err(database_error)? != Some(-1)
    {
        return Ok(None);
    }
    let mut lookup = db.prepare_cached(
        "SELECT a.id,a.feed,a.station FROM fixture_postings p
         CROSS JOIN airings a ON a.id=p.airing
         WHERE p.gram=?1 AND a.start<?4 AND (a.stop>?3 OR a.start>=?3)
         AND EXISTS(SELECT 1 FROM fixture_postings q WHERE q.gram=?2 AND q.airing=p.airing)",
    ).map_err(database_error)?;
    let mut result = Candidates::default();
    for term in terms {
        let mut grams = bigrams(term);
        let first = grams.next().unwrap();
        let last = grams.last().unwrap_or(first);
        let mut rows = lookup.query(params![first, last, from, until]).map_err(database_error)?;
        while let Some(row) = rows.next().map_err(database_error)? {
            result.airings.insert(row.get(0).map_err(database_error)?);
            result.stations.insert(StationKey {
                feed: row.get(1).map_err(database_error)?,
                station: row.get(2).map_err(database_error)?,
            });
        }
    }
    Ok(Some(result))
}

impl GuideStore {
    // Upgrade older guides off the request thread. Imports and their postings
    // commit together. A completed chunk and its cursor also commit together.
    pub(crate) fn prepare_fixture_index(&self, path: &str) {
        static ACTIVE: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);
        if path == ":memory:" || matches!(cursor(&self.0), Ok(Some(-1)) | Err(_)) {
            return;
        }
        let Ok(mut active) = ACTIVE.lock() else { return };
        if !active.insert(path.to_owned()) {
            return;
        }
        let path = path.to_owned();
        let worker_path = path.clone();
        if std::thread::Builder::new()
            .name("guide-fixture-index".into())
            .spawn(move || {
                let _ = backfill(&worker_path);
                if let Ok(mut active) = ACTIVE.lock() {
                    active.remove(&worker_path);
                }
            })
            .is_err()
        {
            active.remove(&path);
        }
    }
}

fn backfill(path: &str) -> rusqlite::Result<()> {
    let mut db = Connection::open(path)?;
    db.busy_timeout(std::time::Duration::from_secs(2))?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA cache_size=-2048;")?;
    loop {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let after = cursor(&tx)?.unwrap_or(0);
        if after == -1 {
            return Ok(());
        }
        let mut last = -1;
        {
            let mut read = tx.prepare_cached(
                "SELECT a.id,a.title,a.subtitle,COALESCE(t.tags,'')
                 FROM airings a LEFT JOIN airing_search_tags t ON t.airing=a.id
                 WHERE a.id>?1 ORDER BY a.id LIMIT 1024",
            )?;
            let mut rows = read.query([after])?;
            let mut write = writer(&tx)?;
            while let Some(row) = rows.next()? {
                last = row.get(0)?;
                let text = |column| row.get_ref(column)?.as_str().map_err(rusqlite::Error::from);
                insert(&mut write, last, text(1)?, text(2)?, text(3)?)?;
            }
        }
        tx.execute("INSERT OR REPLACE INTO guide_meta VALUES (?1,?2)", params![MARKER,last])?;
        tx.commit()?;
        if last == -1 {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
