use super::*;
use crate::display::Display;
use rusqlite::OptionalExtension;
use serde::Deserialize;

const REVISION: &str = include_str!(concat!(env!("OUT_DIR"), "/resume-revision.txt"));
const MAX_ORIGINS: usize = 32;

#[derive(Serialize, Deserialize)]
struct ResumeEntry {
    entry_id: i64,
    anchor: String,
}

#[derive(Serialize, Deserialize)]
struct ResumeChannel {
    id: String,
    name: String,
    group: String,
    provider: String,
    region: Option<String>,
    non_regular: bool,
    anchors: Vec<String>,
    origins: Vec<ResumeEntry>,
    lines: Vec<i64>,
}

pub(super) fn setup(db: &Connection) -> rusqlite::Result<()> {
    let ready: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='startup_resume_preference_delete')",
        [],
        |row| row.get(0),
    )?;
    if ready {
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS startup_resume(
            id INTEGER PRIMARY KEY CHECK(id=1), revision TEXT NOT NULL,
            anchor TEXT NOT NULL, language TEXT NOT NULL, show_adult INTEGER NOT NULL,
            document TEXT NOT NULL
        );",
    )?;
    // Invalidation lives in SQLite so restores and writes from other handles obey it.
    for (table, update) in [
        ("sources", "UPDATE"),
        ("entries", "UPDATE"),
        ("adult_entries", "UPDATE"),
        ("disabled_sources", "UPDATE"),
        ("rule_packs", "UPDATE"),
        ("subscriptions", "UPDATE OF slot,kind,credential_ref"),
    ] {
        for (suffix, event) in [
            ("insert", "INSERT"),
            ("update", update),
            ("delete", "DELETE"),
        ] {
            tx.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS startup_resume_{table}_{suffix}
                 AFTER {event} ON {table} BEGIN DELETE FROM startup_resume WHERE id=1; END;"
            ))?;
        }
    }
    for (suffix, event, row) in [
        ("insert", "INSERT", "NEW"),
        ("update", "UPDATE", "NEW"),
        ("delete", "DELETE", "OLD"),
    ] {
        let keys = format!(
            "('{}','{}')",
            crate::rules::ORDINARY_CHANNEL_RULES,
            crate::rules::SUPPLEMENTAL_CHANNEL_RULES
        );
        let changed = if event == "UPDATE" {
            format!("(NEW.key IN {keys} OR OLD.key IN {keys})")
        } else {
            format!("{row}.key IN {keys}")
        };
        tx.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS startup_resume_preference_{suffix} AFTER {event} ON preferences
             WHEN {changed} BEGIN DELETE FROM startup_resume WHERE id=1; END;"
        ))?;
    }
    tx.commit()
}

impl Catalog {
    pub(crate) fn data_version(&self) -> rusqlite::Result<i64> {
        self.0
            .query_row("PRAGMA data_version", [], |row| row.get(0))
    }

    pub(crate) fn remember_resume(
        &self,
        anchor: &str,
        channel: &Channel,
        display: &Display,
        data_version: i64,
    ) {
        if channel.adult
            || channel.programme_origins.len() > MAX_ORIGINS
            || channel.lines.is_empty()
            || !channel.lines.iter().all(|line| {
                channel
                    .programme_origins
                    .iter()
                    .any(|origin| Arc::ptr_eq(line, &origin.line))
            })
        {
            return;
        }
        let index = ResumeChannel {
            id: channel.id.clone(),
            name: channel.name.clone(),
            group: channel.group.clone(),
            provider: channel.provider.clone(),
            region: channel.region.clone(),
            non_regular: channel.non_regular,
            anchors: channel.anchors.clone(),
            origins: channel
                .programme_origins
                .iter()
                .map(|origin| ResumeEntry {
                    entry_id: origin.line.entry_id,
                    anchor: origin.anchor.clone(),
                })
                .collect(),
            lines: channel.lines.iter().map(|line| line.entry_id).collect(),
        };
        let Ok(document) = serde_json::to_string(&index) else {
            return;
        };
        // Also reject a projection invalidated by a write made through a different connection.
        let _ = self.0.execute(
            "INSERT INTO startup_resume(id,revision,anchor,language,show_adult,document)
             SELECT 1,?1,?2,?3,?4,?5 WHERE (SELECT * FROM pragma_data_version)=?6
             ON CONFLICT(id) DO UPDATE SET revision=excluded.revision,anchor=excluded.anchor,
                language=excluded.language,show_adult=excluded.show_adult,document=excluded.document
             WHERE revision IS NOT excluded.revision OR anchor IS NOT excluded.anchor OR language IS NOT excluded.language
                OR show_adult IS NOT excluded.show_adult OR document IS NOT excluded.document",
            params![REVISION, anchor, display.language.as_deref().unwrap_or(""), display.show_adult, document, data_version],
        );
    }

    pub(crate) fn startup_resume(&self, display: &Display) -> rusqlite::Result<Option<Projection>> {
        // Keep validation and route reads on one database snapshot.
        let tx = self.0.unchecked_transaction()?;
        let stored: Option<(String, String)> = tx.query_row(
            "SELECT document,anchor FROM startup_resume JOIN preferences ON key='last_channel' AND value=anchor
             WHERE id=1 AND revision=?1 AND language=?2 AND show_adult=?3 AND length(document)<=65536",
            params![REVISION, display.language.as_deref().unwrap_or(""), display.show_adult],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        let Some((document, anchor)) = stored else {
            return Ok(None);
        };
        let Ok(index) = serde_json::from_str::<ResumeChannel>(&document) else {
            return Ok(None);
        };
        if !index.anchors.contains(&anchor)
            || index.id.starts_with("raw:")
            || index.lines.is_empty()
            || index.origins.len() > MAX_ORIGINS
            || index
                .origins
                .iter()
                .any(|entry| !index.anchors.contains(&entry.anchor))
        {
            return Ok(None);
        }
        let mut statement = tx.prepare(
            "SELECT e.slot,e.name,e.category,e.address,s.name,
               CASE WHEN sub.kind='xtream' THEN sub.credential_ref END,
               CASE WHEN sub.kind='m3u' THEN sub.credential_ref END
             FROM entries e JOIN sources s USING(slot) LEFT JOIN subscriptions sub USING(slot)
             WHERE e.entry_id=?1 AND NOT EXISTS (SELECT 1 FROM disabled_sources WHERE slot=e.slot)
               AND NOT EXISTS (SELECT 1 FROM adult_entries WHERE entry_id=e.entry_id)",
        )?;
        let mut origins = Vec::with_capacity(index.origins.len());
        let mut raw = Vec::with_capacity(index.origins.len());
        let mut routes = HashMap::with_capacity(index.origins.len());
        for entry in index.origins {
            let Some((slot, name, group, line)) = statement
                .query_row([entry.entry_id], |row| {
                    let slot = row.get(0)?;
                    Ok((
                        slot,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        Arc::new(Line {
                            entry_id: entry.entry_id,
                            source_slot: slot,
                            address: row.get(3)?,
                            source_name: row.get::<_, String>(4)?.into(),
                            credential_ref: row.get::<_, Option<String>>(5)?.map(Arc::from),
                            agent_ref: row.get::<_, Option<String>>(6)?.map(Arc::from),
                        }),
                    ))
                })
                .optional()?
            else {
                return Ok(None);
            };
            if crate::display::adult(&name) || crate::display::adult(&group) {
                return Ok(None);
            }
            routes.insert(entry.entry_id, line.clone());
            let origin = Arc::new(ProgrammeOrigin {
                slot,
                anchor: entry.anchor,
                name,
                station_group: 0,
                folded_name: OnceLock::new(),
                line,
            });
            raw.push(RawChannel {
                id: format!("raw:{}", entry.entry_id),
                provider: group,
                canonical_id: index.id.clone(),
                adult: false,
                origin: origin.clone(),
            });
            origins.push(origin);
        }
        let Some(lines) = index
            .lines
            .iter()
            .map(|id| routes.get(id).cloned())
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(None);
        };
        let channel = Channel {
            id: index.id,
            name: index.name,
            group: index.group,
            region: index.region,
            provider: index.provider,
            anchors: index.anchors,
            lines,
            programme_origins: origins,
            non_regular: index.non_regular,
            rule_priority: None,
            directory_position: u32::MAX,
            restricted_region: false,
            adult: false,
            labels: None,
            guide_keys: Vec::new(),
            guide_ids: Vec::new(),
        };
        Ok(Some((vec![channel], raw)))
    }
}
