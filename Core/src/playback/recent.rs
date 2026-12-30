use super::{Engine, Line};
use crate::catalog::Catalog;
use rusqlite::params;
use std::{
    collections::HashMap,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) const MAX_AGE: u64 = 48 * 3600 * 1000;
pub(super) const LIMIT: usize = 256;

#[derive(Clone, Copy)]
pub(crate) struct RouteSample {
    pub observed_at: u64,
    pub startup_ms: Option<u32>,
}

pub(crate) type RouteSamples = HashMap<[u8; 32], RouteSample>;

pub(crate) struct RouteUpdate {
    pub anchor: String,
    pub successful_engine: Option<Engine>,
    pub key: [u8; 32],
    pub sample: RouteSample,
}

pub(super) fn wall_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(super) fn key(line: &Line, engine: Engine) -> Option<[u8; 32]> {
    fingerprint(line, Some(engine))
}

pub(super) fn source_key(line: &Line) -> Option<[u8; 32]> {
    fingerprint(line, None)
}

fn fingerprint(line: &Line, engine: Option<Engine>) -> Option<[u8; 32]> {
    let identity = serde_json::to_string(&(
        1,
        engine,
        line.source_slot,
        &line.address,
        line.credential_ref.as_deref(),
        line.agent_ref.as_deref(),
    ))
    .ok()?;
    Some(crate::fingerprint::digest(b'L', &identity))
}

impl Catalog {
    // Unlike short-lived route health, the last working player belongs to
    // the channel and survives a refreshed URL or a long viewing break.
    pub(crate) fn load_last_engines(&self) -> rusqlite::Result<HashMap<String, Engine>> {
        let mut query = self
            .0
            .prepare("SELECT anchor, system_player FROM channel_last_engine")?;
        query
            .query_map([], |row| {
                let system: bool = row.get(1)?;
                Ok((
                    row.get(0)?,
                    if system {
                        Engine::System
                    } else {
                        Engine::TvEngine
                    },
                ))
            })?
            .collect()
    }

    pub(crate) fn load_route_samples(&self) -> rusqlite::Result<RouteSamples> {
        let now = wall_millis();
        let mut query = self.0.prepare(
            "SELECT route_key, CASE WHEN observed_at < 1000000000000
                    THEN observed_at * 1000 ELSE observed_at END AS observed_ms, startup_ms
             FROM recent_channel_route WHERE observed_ms BETWEEN ?1 AND ?2
             ORDER BY observed_ms DESC, rowid DESC LIMIT ?3",
        )?;
        let rows = query.query_map(params![now.saturating_sub(MAX_AGE), now, LIMIT], |row| {
            Ok((
                row.get::<_, [u8; 32]>(0)?,
                RouteSample {
                    observed_at: row.get(1)?,
                    startup_ms: u32::try_from(row.get::<_, i64>(2)?).ok(),
                },
            ))
        })?;
        rows.collect()
    }

    pub(crate) fn store_route_sample(&self, update: RouteUpdate) -> rusqlite::Result<()> {
        let sample = update.sample;
        let tx = self.0.unchecked_transaction()?;
        if let Some(engine) = update.successful_engine {
            tx.execute(
                "INSERT INTO channel_last_engine(anchor, system_player) VALUES(?1, ?2)
                 ON CONFLICT(anchor) DO UPDATE SET system_player=excluded.system_player
                 WHERE system_player<>excluded.system_player",
                params![update.anchor, engine == Engine::System],
            )?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO recent_channel_route VALUES(?1,?2,?3)",
            params![
                update.key.as_slice(),
                sample.observed_at,
                sample.startup_ms.map_or(-1, i64::from)
            ],
        )?;
        tx.execute(
            "DELETE FROM recent_channel_route WHERE route_key IN
             (SELECT route_key FROM recent_channel_route ORDER BY observed_at DESC,rowid DESC LIMIT -1 OFFSET ?1)",
            [LIMIT],
        )?;
        tx.commit()
    }
}
