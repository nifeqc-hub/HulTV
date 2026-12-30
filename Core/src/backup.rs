// Only configuration belongs here. No playback entries, validators, EPG or Keychain references.
use super::{Core, programme_preferences::Editorial, programme_rules, rules, storage_error};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const LIMIT: usize = 16 * 1024 * 1024;
type Result<T> = std::result::Result<T, &'static str>;
type Pack = (String, String, bool, i64);
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Subscription {
    slot: u32,
    name: String,
    namespace: String,
    kind: String,
    identity: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    version: u32,
    profile: String,
    created: u64,
    compact: bool,
    subscriptions: Vec<Subscription>,
    channels: Vec<Pack>,
    programmes: Vec<Pack>,
    favorites: Vec<String>,
    groups: Vec<String>,
    members: Vec<(String, String)>,
    last: Option<String>,
    featured: Vec<(i64, String, String)>,
    corrections: Vec<(u32, String, String, String)>,
    preferences: Vec<(String, String)>,
    categories: Vec<(String, String)>,
}

pub(super) struct Preview {
    pub token: u64,
    revision: (u64, i64),
    package: Package,
    clear: Vec<u32>,
    pending: HashSet<u32>,
}

fn revision(db: &Connection) -> Result<(u64, i64)> {
    Ok((
        db.total_changes(),
        db.query_row("PRAGMA data_version", [], |r| r.get(0))
            .map_err(storage_error)?,
    ))
}

fn rows<T>(
    db: &Connection,
    sql: &str,
    read: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut stmt = db.prepare(sql).map_err(storage_error)?;
    stmt.query_map([], read)
        .map_err(storage_error)?
        .collect::<rusqlite::Result<_>>()
        .map_err(storage_error)
}

fn packs(r: &rusqlite::Row<'_>) -> rusqlite::Result<Pack> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
}
fn pair(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String)> {
    Ok((r.get(0)?, r.get(1)?))
}

impl Package {
    fn read(db: &Connection, created: u64, compact: bool) -> Result<Self> {
        Ok(Self {
            version: 1,
            profile: "iptv-local".into(),
            created,
            compact,
            subscriptions: rows(
                db,
                "SELECT slot,name,namespace,kind,identity FROM sources JOIN subscription_identity USING(slot) ORDER BY slot",
                |r| {
                    Ok(Subscription {
                        slot: r.get(0)?,
                        name: r.get(1)?,
                        namespace: r.get(2)?,
                        kind: r.get(3)?,
                        identity: r.get(4)?,
                    })
                },
            )?,
            channels: rows(
                db,
                "SELECT id,document,enabled,priority FROM rule_packs ORDER BY priority,id",
                packs,
            )?,
            programmes: rows(
                db,
                "SELECT id,document,enabled,priority FROM programme_rule_packs ORDER BY priority,id",
                packs,
            )?,
            favorites: rows(db, "SELECT anchor FROM favorites ORDER BY rowid", |r| {
                r.get(0)
            })?,
            groups: rows(db, "SELECT name FROM personal_groups ORDER BY rowid", |r| {
                r.get(0)
            })?,
            members: rows(
                db,
                "SELECT name,anchor FROM group_members ORDER BY rowid",
                pair,
            )?,
            last: db
                .query_row(
                    "SELECT (SELECT value FROM preferences WHERE key='last_channel')",
                    [],
                    |r| r.get(0),
                )
                .map_err(storage_error)?,
            featured: rows(
                db,
                "SELECT id,name,category FROM featured_programmes",
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?,
            corrections: rows(
                db,
                "SELECT slot,anchor,title,target FROM programme_corrections",
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?,
            preferences: rows(db, "SELECT id,document FROM programme_preferences", pair)?,
            categories: rows(db, "SELECT id,category FROM programme_categories", pair)?,
        })
    }

    fn validate(&self) -> Result<()> {
        if self.profile != "iptv-local" || self.version != 1 {
            return Err("backupVersion");
        }
        let mut slots = HashSet::new();
        for source in &self.subscriptions {
            if source.slot == 0
                || !slots.insert(source.slot)
                || source.name.trim().is_empty()
                || !matches!(source.kind.as_str(), "m3u" | "xtream")
                || source.identity.len() != 32
                || !source.identity.bytes().all(|v| v.is_ascii_hexdigit())
            {
                return Err("invalidBackup");
            }
        }
        for (id, text, _, _) in &self.channels {
            if rules::parse_bundle(text).map_err(|_| "invalidBackup")?.id != *id {
                return Err("invalidBackup");
            }
        }
        for (id, text, _, _) in &self.programmes {
            if programme_rules::parse(text)
                .map_err(|_| "invalidBackup")?
                .id
                != *id
            {
                return Err("invalidBackup");
            }
        }
        Ok(())
    }

    fn replace_preferences(&self, db: &Connection) -> rusqlite::Result<()> {
        db.execute_batch("DELETE FROM group_members; DELETE FROM personal_groups; DELETE FROM favorites;
            DELETE FROM preferences WHERE key IN ('last_channel', 'programme_rules_import_error');
            DELETE FROM rule_packs; DELETE FROM programme_rule_packs; DELETE FROM featured_programmes;
            DELETE FROM programme_corrections; DELETE FROM programme_preferences; DELETE FROM programme_categories;")?;
        for (sql, items) in [
            ("INSERT INTO favorites VALUES(?)", &self.favorites),
            ("INSERT INTO personal_groups VALUES(?)", &self.groups),
        ] {
            let mut stmt = db.prepare(sql)?;
            for v in items {
                stmt.execute([v])?;
            }
        }
        for (sql, items) in [
            ("INSERT INTO group_members VALUES(?,?)", &self.members),
            (
                "INSERT INTO programme_preferences VALUES(?,?)",
                &self.preferences,
            ),
            (
                "INSERT INTO programme_categories VALUES(?,?)",
                &self.categories,
            ),
        ] {
            let mut stmt = db.prepare(sql)?;
            for (a, b) in items {
                stmt.execute(params![a, b])?;
            }
        }
        for (sql, items) in [
            ("INSERT INTO rule_packs VALUES(?,?,?,?)", &self.channels),
            (
                "INSERT INTO programme_rule_packs VALUES(?,?,?,?)",
                &self.programmes,
            ),
        ] {
            let mut stmt = db.prepare(sql)?;
            for (id, doc, enabled, priority) in items {
                stmt.execute(params![id, doc, enabled, priority])?;
            }
        }
        if let Some(anchor) = &self.last {
            db.execute("INSERT INTO preferences VALUES('last_channel',?)", [anchor])?;
        }
        for (id, name, category) in &self.featured {
            db.execute(
                "INSERT INTO featured_programmes VALUES(?,?,?)",
                params![id, name, category],
            )?;
        }
        let mut insert = db.prepare("INSERT INTO programme_corrections VALUES(?,?,?,?)")?;
        for (slot, anchor, title, target) in &self.corrections {
            insert.execute(params![slot, anchor, title, target])?;
        }
        Ok(())
    }
}

#[cfg(any(test, target_os = "tvos"))]
#[path = "device_config.rs"]
mod device_config;

impl Core {
    pub(super) fn cancel_backup(&mut self, token: u64) -> Result<Value> {
        if self.restore.as_ref().is_some_and(|p| p.token == token) {
            self.restore = None;
        }
        Ok(json!({}))
    }

    pub(super) fn create_backup(&mut self, created: u64, compact: bool) -> Result<Value> {
        let db = &self.catalog.0;
        let _snapshot = db.unchecked_transaction().map_err(storage_error)?;
        let package = Package::read(db, created, compact)?;
        let document = serde_json::to_string(&package).map_err(|_| "invalidBackup")?;
        if document.len() > LIMIT {
            return Err("backupLimit");
        }
        package.validate()?;
        self.restore = None;
        Ok(json!({"backup_document":document}))
    }

    pub(super) fn preview_backup(&mut self, document: &str, missing: Vec<u32>) -> Result<Value> {
        self.restore = None;
        if document.len() > LIMIT {
            return Err("backupLimit");
        }
        let package: Package = serde_json::from_str(document).map_err(|_| "invalidBackup")?;
        package.validate()?;
        let db = &self.catalog.0;
        let _snapshot = db.unchecked_transaction().map_err(storage_error)?;
        let revision = revision(db)?;
        let current: HashMap<u32, Option<String>> = rows(
            db,
            "SELECT slot,identity FROM sources LEFT JOIN subscription_identity USING(slot)",
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
        .into_iter()
        .collect();
        let mut keep = HashSet::new();
        let missing: HashSet<_> = missing.into_iter().collect();
        let mut pending = HashSet::new();
        for s in &package.subscriptions {
            match current.get(&s.slot) {
                Some(None) => return Err("backupConflict"),
                Some(Some(id))
                    if id == &s.identity
                        && !missing.contains(&s.slot)
                        && self
                            .catalog
                            .subscription(s.slot)
                            .map_err(storage_error)?
                            .is_some_and(|sub| sub.kind == s.kind) =>
                {
                    keep.insert(s.slot);
                }
                _ => {
                    pending.insert(s.slot);
                }
            }
        }
        let clear: Vec<_> = current
            .iter()
            .filter_map(|(&slot, id)| (id.is_some() && !keep.contains(&slot)).then_some(slot))
            .collect();
        let removed = clear.iter().filter(|s| !pending.contains(s)).count();
        self.next_preview += 1;
        let token = self.next_preview;
        let reply = json!({"backup_preview":{"token":token,"created":package.created,"sources":package.subscriptions.len(),
            "pending":pending.len(),"removed":removed,"channels":package.channels.len(),"programmes":package.programmes.len(),
            "favorites":package.favorites.len(),"groups":package.groups.len(),"compact":package.compact}});
        self.restore = Some(Preview {
            token,
            revision,
            package,
            clear,
            pending,
        });
        Ok(reply)
    }

    pub(super) fn restore_backup(&mut self, token: u64) -> Result<Value> {
        if !self.playback.lock().map_err(|_| "internalError")?.is_idle() {
            return Err("backupBusy");
        }
        let p = self
            .restore
            .take()
            .filter(|p| p.token == token)
            .ok_or("staleBackup")?;
        let tx = self
            .catalog
            .0
            .unchecked_transaction()
            .map_err(storage_error)?;
        if revision(&tx)? != p.revision {
            return Err("staleBackup");
        }
        let mut retired = tx
            .prepare("SELECT credential FROM rule_feeds")
            .map_err(storage_error)?
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(storage_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage_error)?;
        for slot in &p.clear {
            if let Some(sub) = self.catalog.subscription(*slot).map_err(storage_error)? {
                retired.push(sub.credential_ref)
            }
            for sql in [
                "DELETE FROM subscriptions WHERE slot=?",
                "DELETE FROM xtream_stations WHERE slot=?",
                "DELETE FROM entries WHERE slot=?",
                "DELETE FROM channel_source_prefs WHERE slot=?",
                "DELETE FROM sources WHERE slot=?",
            ] {
                tx.execute(sql, [slot]).map_err(storage_error)?;
            }
        }
        for s in &p.package.subscriptions {
            tx.execute("INSERT INTO sources VALUES(?,?,?) ON CONFLICT(slot) DO UPDATE SET name=excluded.name, namespace=excluded.namespace",
                params![s.slot,s.name,s.namespace]).map_err(storage_error)?;
            if p.pending.contains(&s.slot) {
                tx.execute(
                    "INSERT INTO subscription_identity VALUES(?,?,?)",
                    params![s.slot, s.kind, s.identity],
                )
                .map_err(storage_error)?;
            }
        }
        p.package.replace_preferences(&tx).map_err(storage_error)?;
        Editorial::read(&self.catalog)?;
        let index = rules::RuleIndex::compile(self.catalog.rule_packs().map_err(storage_error)?);
        let (channels, raw) = self
            .catalog
            .project(&index, &self.display)
            .map_err(storage_error)?;
        let mut reply = self.snapshot_for(&channels, &raw, &index, self.catalog_version + 1)?;
        reply["retired_sources"] = json!(retired);
        reply["cleared_slots"] = json!(p.clear);
        tx.commit().map_err(storage_error)?;
        if let Ok(mut player) = self.playback.lock() {
            for slot in &p.clear {
                player.prune_pinned_slot(*slot);
            }
        }
        self.channel_rules = index;
        self.publish_catalog((channels, raw));
        self.mark_programmes_changed();
        self.preview = None;
        self.programme_rule_preview = None;
        Ok(reply)
    }
}
