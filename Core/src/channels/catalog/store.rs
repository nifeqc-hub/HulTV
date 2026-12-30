use super::{Catalog, Entry, Source, parse, resume};
use rusqlite::{Connection, Transaction, params};
use std::collections::HashMap;

impl Catalog {
    pub fn open(path: &str) -> rusqlite::Result<Self> {
        let db = Connection::open(path)?;
        let _ = db.busy_timeout(std::time::Duration::from_secs(5));
        if !path.is_empty() && path != ":memory:" {
            let _ = db.pragma_update(None, "journal_mode", "WAL");
        }
        db.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS sources(
               slot INTEGER PRIMARY KEY, name TEXT NOT NULL, namespace TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS source_instances(
               slot INTEGER PRIMARY KEY REFERENCES sources(slot) ON DELETE CASCADE, id TEXT NOT NULL
             );
             INSERT OR IGNORE INTO source_instances SELECT slot,lower(hex(randomblob(16))) FROM sources;
             CREATE TRIGGER IF NOT EXISTS source_instance_added AFTER INSERT ON sources BEGIN
               INSERT INTO source_instances VALUES(NEW.slot,lower(hex(randomblob(16))));
             END;
             CREATE TABLE IF NOT EXISTS disabled_sources(
               slot INTEGER PRIMARY KEY REFERENCES sources(slot) ON DELETE CASCADE
             );
             CREATE TABLE IF NOT EXISTS entries(
               entry_id INTEGER PRIMARY KEY AUTOINCREMENT,
               slot INTEGER NOT NULL REFERENCES sources(slot),
               position INTEGER NOT NULL, name TEXT NOT NULL, channel_id TEXT NOT NULL,
               category TEXT NOT NULL, address TEXT NOT NULL,
               UNIQUE (slot, position)
             );
             CREATE TABLE IF NOT EXISTS adult_entries(
               entry_id INTEGER PRIMARY KEY REFERENCES entries(entry_id) ON DELETE CASCADE
             );
             CREATE TABLE IF NOT EXISTS xtream_stations(
               slot INTEGER REFERENCES sources(slot), stream TEXT, station TEXT NOT NULL, PRIMARY KEY(slot,stream)
             );
             CREATE TABLE IF NOT EXISTS subscriptions(
               slot INTEGER PRIMARY KEY REFERENCES sources(slot),
               kind TEXT NOT NULL, credential_ref TEXT NOT NULL, revision INTEGER NOT NULL,
               etag TEXT, modified TEXT, last_success INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS source_content(
               slot INTEGER PRIMARY KEY REFERENCES subscriptions(slot) ON DELETE CASCADE, digest BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS subscription_identity(
               slot INTEGER PRIMARY KEY REFERENCES sources(slot) ON DELETE CASCADE,
               kind TEXT NOT NULL, identity TEXT NOT NULL
             );
             INSERT OR IGNORE INTO subscription_identity SELECT slot,kind,hex(randomblob(16)) FROM subscriptions;
             CREATE TRIGGER IF NOT EXISTS subscription_added AFTER INSERT ON subscriptions BEGIN
               INSERT INTO subscription_identity VALUES(NEW.slot, NEW.kind, hex(randomblob(16))) ON CONFLICT(slot) DO UPDATE SET kind=excluded.kind, identity=excluded.identity;
             END;
             CREATE TRIGGER IF NOT EXISTS subscription_changed AFTER UPDATE ON subscriptions
             WHEN OLD.credential_ref != NEW.credential_ref OR OLD.kind != NEW.kind BEGIN
               UPDATE subscription_identity SET kind=NEW.kind, identity=hex(randomblob(16)) WHERE slot=NEW.slot;
             END;
             CREATE TABLE IF NOT EXISTS rule_packs(
               id TEXT PRIMARY KEY, document TEXT NOT NULL, enabled INTEGER NOT NULL, priority INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS channel_watch(
               anchor TEXT NOT NULL, day INTEGER NOT NULL, samples INTEGER NOT NULL,
               last_seen INTEGER NOT NULL, PRIMARY KEY(day, anchor)
             );
             CREATE TABLE IF NOT EXISTS favorites(anchor TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS personal_groups(name TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS group_members(
               name TEXT NOT NULL REFERENCES personal_groups(name) ON UPDATE CASCADE ON DELETE CASCADE,
               anchor TEXT NOT NULL, PRIMARY KEY(name, anchor)
             );
             CREATE TABLE IF NOT EXISTS preferences(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS recent_channel_route(
               route_key BLOB PRIMARY KEY, observed_at INTEGER NOT NULL, startup_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS channel_last_engine(
               anchor TEXT PRIMARY KEY, system_player INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS programme_rule_packs(
               id TEXT PRIMARY KEY, document TEXT NOT NULL, enabled INTEGER NOT NULL, priority INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS featured_programmes(
               id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, category TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS programme_corrections(
               slot INTEGER NOT NULL, anchor TEXT NOT NULL, title TEXT NOT NULL, target TEXT NOT NULL,
               PRIMARY KEY(slot, anchor, title)
             );
             CREATE TABLE IF NOT EXISTS programme_preferences(id TEXT PRIMARY KEY,document TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS programme_categories(id TEXT PRIMARY KEY, category TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS channel_source_prefs(anchor TEXT PRIMARY KEY, slot INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS channel_engine_prefs(anchor TEXT PRIMARY KEY, engine TEXT NOT NULL);",
        )?;
        #[cfg(any(test, target_os = "tvos"))]
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS recovery_entries(
            slot INTEGER NOT NULL REFERENCES sources(slot) ON DELETE CASCADE,
            entry_id INTEGER PRIMARY KEY, fingerprint BLOB NOT NULL)",
        )?;
        crate::rule_feeds::setup(&db)?;
        resume::setup(&db)?;
        Ok(Self(db))
    }

    #[cfg(test)]
    pub fn import(
        &mut self,
        slot: u32,
        name: &str,
        namespace: &str,
        text: &str,
        base: Option<&str>,
    ) -> Result<(), &'static str> {
        let tx = self.0.transaction().map_err(|_| "catalogUnavailable")?;
        Self::write_import(&tx, slot, name, namespace, text, base)?;
        tx.commit().map_err(|_| "catalogUnavailable")
    }

    pub fn write_import(
        tx: &Transaction<'_>,
        slot: u32,
        name: &str,
        namespace: &str,
        text: &str,
        base: Option<&str>,
    ) -> Result<(), &'static str> {
        if slot == 0 || name.trim().is_empty() {
            return Err("invalidSource");
        }
        let entries = parse(text, base)?;
        let db_error = |_| "catalogUnavailable";
        tx.execute("DELETE FROM subscriptions WHERE slot=?1", [slot])
            .map_err(db_error)?;
        tx.execute("DELETE FROM subscription_identity WHERE slot=?1", [slot])
            .map_err(db_error)?;
        replace_entries(tx, slot, name, namespace, entries, false).map_err(db_error)?;
        Ok(())
    }

    pub fn sources(&self) -> rusqlite::Result<Vec<Source>> {
        let mut query = self
            .0
            .prepare("SELECT s.slot, s.name, s.namespace, i.kind, sub.last_success, (SELECT COUNT(*) FROM entries e WHERE e.slot = s.slot), NOT EXISTS(SELECT 1 FROM disabled_sources d WHERE d.slot=s.slot), instance.id FROM sources s JOIN source_instances instance ON instance.slot=s.slot LEFT JOIN subscription_identity i ON i.slot = s.slot LEFT JOIN subscriptions sub ON sub.slot = s.slot ORDER BY s.slot")?;
        query
            .query_map([], |row| {
                Ok(Source {
                    slot: row.get(0)?,
                    name: row.get(1)?,
                    namespace: row.get(2)?,
                    kind: row.get(3)?,
                    last_success: row.get(4)?,
                    channel_count: row.get::<_, i64>(5)?.max(0) as usize,
                    enabled: row.get(6)?,
                    instance: row.get(7)?,
                })
            })?
            .collect()
    }

    pub fn export_m3u(&self, slot: Option<u32>) -> rusqlite::Result<(String, usize)> {
        let mut query = self.0.prepare(
            "SELECT e.name, e.channel_id, e.category, e.address
             FROM entries e
             LEFT JOIN subscriptions sub ON sub.slot = e.slot
             WHERE (?1 IS NULL OR e.slot = ?1)
               AND COALESCE(sub.kind, '') != 'xtream'
             ORDER BY e.slot, e.position",
        )?;
        let rows = query.query_map([slot], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut out = String::from("#EXTM3U\n");
        let mut count = 0usize;
        for row in rows {
            let (name, channel_id, category, address) = row?;
            let addr = address.trim();
            if !(addr.starts_with("http://") || addr.starts_with("https://")) {
                continue;
            }
            let clean_name = name.replace(['\r', '\n'], " ");
            let clean_id = channel_id.replace(['"', '\r', '\n'], "");
            let clean_cat = category.replace(['"', '\r', '\n'], "");
            out.push_str("#EXTINF:-1");
            if !clean_id.is_empty() {
                out.push_str(" tvg-id=\"");
                out.push_str(&clean_id);
                out.push('"');
            }
            if !clean_cat.is_empty() {
                out.push_str(" group-title=\"");
                out.push_str(&clean_cat);
                out.push('"');
            }
            out.push(',');
            out.push_str(&clean_name);
            out.push('\n');
            out.push_str(addr);
            out.push('\n');
            count += 1;
        }
        Ok((out, count))
    }

    pub fn export_matchable_channel_names(&self) -> rusqlite::Result<Vec<String>> {
        let mut query = self.0.prepare(
            "SELECT e.name
             FROM entries e
             ORDER BY e.slot, e.position",
        )?;
        let rows = query.query_map([], |row| row.get::<_, String>(0))?;
        let mut seen = std::collections::HashSet::new();
        let mut names = Vec::new();
        for row in rows {
            let raw = row?;
            let cleaned = raw.replace(['\r', '\n'], " ");
            let trimmed = cleaned.trim();
            if trimmed.is_empty() || trimmed.contains("://") {
                continue;
            }
            if seen.insert(trimmed.to_owned()) {
                names.push(trimmed.to_owned());
            }
        }
        Ok(names)
    }
}

#[cfg(any(test, target_os = "tvos"))]
impl Entry {
    pub(crate) fn recovery_key(&self) -> [u8; 32] {
        crate::fingerprint::digest(
            9,
            &serde_json::to_string(&(&self.name, &self.id, &self.group, &self.address)).unwrap(),
        )
    }
}

pub fn replace_entries(
    tx: &Transaction<'_>,
    slot: u32,
    name: &str,
    namespace: &str,
    entries: Vec<Entry>,
    same_subscription: bool,
) -> rusqlite::Result<()> {
    let rotating = same_subscription
        && entries.iter().any(|e| e.id.is_empty())
        && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sources WHERE slot=?1 AND namespace=?2)",
            params![slot, namespace.trim()],
            |row| row.get::<_, bool>(0),
        )?;
    tx.execute(
        "INSERT INTO sources VALUES (?1, ?2, ?3)
         ON CONFLICT(slot) DO UPDATE SET name=excluded.name, namespace=excluded.namespace",
        params![slot, name.trim(), namespace.trim()],
    )?;
    let mut old_ids = HashMap::<Entry, Vec<i64>>::new();
    {
        let mut query = tx.prepare("SELECT entry_id, name, channel_id, category, address FROM entries WHERE slot=?1 ORDER BY position DESC")?;
        let rows = query.query_map([slot], |row| {
            Ok((
                row.get(0)?,
                Entry {
                    adult: false,
                    name: row.get(1)?,
                    id: row.get(2)?,
                    group: row.get(3)?,
                    address: row.get(4)?,
                },
            ))
        })?;
        for row in rows {
            let (id, entry) = row?;
            old_ids.entry(entry).or_default().push(id);
        }
    }
    // A name without a provider ID is only a fallback within one unchanged subscription.
    // Keep exact entry IDs first. Never guess between duplicate labels.
    let mut rotated = HashMap::new();
    if rotating {
        let mut unique = HashMap::new();
        for (position, entry) in entries.iter().enumerate() {
            if entry.id.is_empty() {
                unique
                    .entry((&entry.name, &entry.group))
                    .and_modify(|v| *v = None)
                    .or_insert(Some((position, None)));
            }
        }
        for (entry, ids) in &old_ids {
            if entry.id.is_empty() {
                if let Some(candidate) = unique.get_mut(&(&entry.name, &entry.group)) {
                    *candidate = match (*candidate, ids.as_slice()) {
                        (Some((position, None)), [id]) => Some((position, Some(*id))),
                        _ => None,
                    };
                }
            }
        }
        rotated.extend(unique.into_values().filter_map(|value| {
            let (position, id) = value?;
            Some((position, id?))
        }));
    }
    tx.execute("DELETE FROM xtream_stations WHERE slot=?1", [slot])?;
    tx.execute("DELETE FROM entries WHERE slot=?1", [slot])?;
    #[cfg(any(test, target_os = "tvos"))]
    let mut recovered = {
        let mut pending =
            tx.prepare("SELECT fingerprint,entry_id FROM recovery_entries WHERE slot=?")?;
        let keys = pending
            .query_map([slot], |r| {
                Ok((r.get::<_, [u8; 32]>(0)?, r.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<HashMap<_, _>>>()?;
        if !keys.is_empty() {
            tx.execute("DELETE FROM recovery_entries WHERE slot=?", [slot])?;
        }
        keys
    };
    let mut insert = tx.prepare(
        "INSERT INTO entries (entry_id, slot, position, name, channel_id, category, address) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"
    )?;
    for (position, mut entry) in entries.into_iter().enumerate() {
        // A visibility flag is metadata, not part of the source identity.
        let adult = std::mem::take(&mut entry.adult);
        let id = old_ids
            .get_mut(&entry)
            .and_then(Vec::pop)
            .or_else(|| rotated.remove(&position));
        #[cfg(any(test, target_os = "tvos"))]
        let id = if recovered.is_empty() {
            id
        } else {
            id.or_else(|| recovered.remove(&entry.recovery_key()))
        };
        insert.execute(params![
            id,
            slot,
            position,
            entry.name,
            entry.id,
            entry.group,
            entry.address
        ])?;
        if adult {
            tx.execute(
                "INSERT INTO adult_entries VALUES (?1)",
                [tx.last_insert_rowid()],
            )?;
        }
    }
    Ok(())
}
