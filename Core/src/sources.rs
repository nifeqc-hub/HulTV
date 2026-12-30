use crate::catalog::{Catalog, Entry, parse, replace_entries};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const DEFAULT_USER_AGENT: &str = "MediaPlayer/1.0";

#[allow(dead_code)]
pub fn sanitize_user_agent(raw: Option<&str>) -> Option<String> {
    let text = raw?;
    let clean: String = text
        .chars()
        .filter(|c| (' '..='~').contains(c))
        .take(256)
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum SourceKind {
    M3u,
    Xtream,
}

impl SourceKind {
    fn key(self) -> &'static str {
        match self {
            Self::M3u => "m3u",
            Self::Xtream => "xtream",
        }
    }
}

#[derive(Deserialize)]
pub struct SourceUpdate {
    pub slot: u32,
    pub name: String,
    pub namespace: String,
    pub kind: SourceKind,
    pub credential_ref: String,
    pub expected_revision: u64,
    pub etag: Option<String>,
    pub modified: Option<String>,
    pub checked_at: u64,
    pub body: String,
    pub base: Option<String>,
    pub categories: Option<String>,
}

#[derive(Serialize)]
pub struct Subscription {
    pub kind: String,
    pub credential_ref: String,
    pub revision: u64,
    pub etag: Option<String>,
    pub modified: Option<String>,
    pub last_success: u64,
}

impl SourceUpdate {
    pub fn digest(&self) -> [u8; 32] {
        crate::fingerprint::content(
            b"playlist-v1",
            &[
                Some(self.kind.key()),
                Some(&self.credential_ref),
                Some(&self.name),
                Some(&self.namespace),
                self.base.as_deref(),
                self.categories.as_deref(),
                Some(&self.body),
            ],
        )
    }
}

impl Catalog {
    pub fn validate_content(&self, input: &SourceUpdate, digest: &[u8]) -> rusqlite::Result<bool> {
        let changed = self.0.execute(
            "UPDATE subscriptions SET revision=revision+1, last_success=?3,etag=?4,modified=?5
             WHERE slot=?1 AND revision=?2 AND credential_ref=?6 AND kind=?7
             AND EXISTS(SELECT 1 FROM source_content WHERE slot=?1 AND digest=?8)
             AND EXISTS(SELECT 1 FROM entries WHERE slot=?1)",
            params![
                input.slot,
                input.expected_revision,
                input.checked_at,
                input.etag,
                input.modified,
                input.credential_ref,
                input.kind.key(),
                digest
            ],
        )?;
        Ok(changed == 1)
    }

    pub fn subscription(&self, slot: u32) -> rusqlite::Result<Option<Subscription>> {
        self.0.query_row(
            "SELECT kind, credential_ref, revision,
            CASE WHEN valid THEN etag END, CASE WHEN valid THEN modified END,last_success
            FROM (SELECT *, EXISTS(SELECT 1 FROM entries WHERE slot=?1) AS valid FROM subscriptions WHERE slot=?1)",
            [slot],
            |row| Ok(Subscription {
                kind: row.get(0)?,
                credential_ref: row.get(1)?,
                revision: row.get(2)?,
                etag: row.get(3)?,
                modified: row.get(4)?,
                last_success: row.get(5)?,
            }),
        ).optional()
    }

    pub fn write_subscription(
        &self,
        tx: &rusqlite::Transaction<'_>,
        update: SourceUpdate,
    ) -> Result<(), &'static str> {
        if update.slot == 0 || update.name.trim().is_empty() || update.credential_ref.is_empty() {
            return Err("invalidSource");
        }
        let previous = self
            .subscription(update.slot)
            .map_err(|_| "catalogUnavailable")?;
        if previous.as_ref().map_or(0, |value| value.revision) != update.expected_revision {
            return Err("staleSource");
        }
        let mut guide_ids = HashMap::new();
        let entries = match update.kind {
            SourceKind::M3u => parse(&update.body, update.base.as_deref())?,
            SourceKind::Xtream => parse_xtream(
                &update.body,
                update.categories.as_deref().unwrap_or("[]"),
                &mut guide_ids,
            )?,
        };
        let same_subscription = previous.as_ref().is_some_and(|old| {
            old.kind == update.kind.key() && old.credential_ref == update.credential_ref
        });
        replace_entries(
            tx,
            update.slot,
            &update.name,
            &update.namespace,
            entries,
            same_subscription,
        )
        .map_err(|_| "catalogUnavailable")?;
        let mut insert_station = tx
            .prepare("INSERT INTO xtream_stations VALUES (?1,?2,?3)")
            .map_err(|_| "catalogUnavailable")?;
        for (stream, station) in guide_ids {
            if let Some(station) = station {
                insert_station
                    .execute(params![update.slot, stream, station])
                    .map_err(|_| "catalogUnavailable")?;
            }
        }
        tx.execute(
            "INSERT INTO subscriptions VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(slot) DO UPDATE SET kind=excluded.kind, credential_ref=excluded.credential_ref,
             revision=excluded.revision, etag=excluded.etag, modified=excluded.modified, last_success=excluded.last_success",
            params![update.slot, update.kind.key(), update.credential_ref, update.expected_revision + 1,
                    update.etag, update.modified, update.checked_at],
        ).map_err(|_| "catalogUnavailable")?;
        Ok(())
    }

    pub fn unchanged_subscription(
        &mut self,
        slot: u32,
        revision: u64,
        checked_at: u64,
    ) -> Result<(), &'static str> {
        let count = self.0.execute(
            "UPDATE subscriptions SET revision=revision+1, last_success=?3 WHERE slot=?1 AND revision=?2
             AND (etag IS NOT NULL OR modified IS NOT NULL)
             AND EXISTS(SELECT 1 FROM entries WHERE slot=?1)",
            params![slot, revision, checked_at],
        ).map_err(|_| "catalogUnavailable")?;
        if count == 1 {
            Ok(())
        } else {
            Err("staleSource")
        }
    }
}

#[derive(Deserialize)]
struct XtreamCategory {
    category_id: WireID,
    category_name: String,
}

#[derive(Deserialize)]
struct XtreamStream {
    is_adult: Option<serde_json::Value>,
    epg_channel_id: Option<serde_json::Value>,
    stream_id: WireID,
    name: String,
    category_id: Option<WireID>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WireID {
    Number(u64),
    Text(String),
}

impl WireID {
    fn value(self) -> String {
        match self {
            Self::Number(id) => id.to_string(),
            Self::Text(id) => id,
        }
    }
}

fn parse_xtream(
    body: &str,
    categories: &str,
    guide_ids: &mut HashMap<String, Option<String>>,
) -> Result<Vec<Entry>, &'static str> {
    if body.len() > 24 * 1024 * 1024 || categories.len() > 4 * 1024 * 1024 {
        return Err("invalidXtream");
    }
    let categories: Vec<XtreamCategory> =
        serde_json::from_str(categories).map_err(|_| "invalidXtream")?;
    let groups: HashMap<_, _> = categories
        .into_iter()
        .map(|entry| (entry.category_id.value(), entry.category_name))
        .collect();
    let streams: Vec<XtreamStream> = serde_json::from_str(body).map_err(|_| "invalidXtream")?;
    if streams.is_empty() {
        return Err("invalidXtream");
    }
    streams
        .into_iter()
        .map(|stream| {
            let id = stream
                .stream_id
                .value()
                .parse::<u64>()
                .map_err(|_| "invalidXtream")?;
            if id == 0 || stream.name.trim().is_empty() {
                return Err("invalidXtream");
            }
            let id = id.to_string();
            let station = stream
                .epg_channel_id
                .and_then(|value| match value {
                    serde_json::Value::String(s) => Some(s.trim().to_owned()),
                    serde_json::Value::Number(n) if n.is_u64() => Some(n.to_string()),
                    _ => None,
                })
                .filter(|s| !s.is_empty() && s.len() <= 1024);
            guide_ids
                .entry(id.clone())
                .and_modify(|v| *v = None)
                .or_insert(station);
            let group = stream
                .category_id
                .and_then(|key| groups.get(&key.value()).cloned())
                .unwrap_or_default();
            Ok(Entry {
                adult: stream
                    .is_adult
                    .is_some_and(|v| v == true || v == 1 || v == "1" || v == "true"),
                name: stream.name,
                id: id.clone(),
                group,
                address: id,
            })
        })
        .collect()
}
