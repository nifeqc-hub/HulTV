use crate::catalog::{Catalog, Channel};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Serialize)]
pub struct PersonalDirectory<'a> {
    pub favorites: Vec<&'a str>,
    pub groups: Vec<Group<'a>>,
    pub last_channel: Option<&'a str>,
}

#[derive(Serialize)]
pub struct Group<'a> {
    pub name: String,
    pub channels: Vec<&'a str>,
}

fn anchor_owners<'a>(
    channels: &'a [Channel],
    wanted: Option<&HashSet<&str>>,
) -> HashMap<&'a str, &'a str> {
    let mut owners = HashMap::new();
    for channel in channels {
        for anchor in &channel.anchors {
            if wanted.is_none_or(|keys| keys.contains(anchor.as_str())) {
                owners.entry(anchor.as_str()).or_insert(channel.id.as_str());
            }
        }
        if wanted.is_some_and(|keys| owners.len() == keys.len()) {
            break;
        }
    }
    owners
}

fn resolve_anchors<'a>(owners: &HashMap<&str, &'a str>, anchors: &[String]) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    anchors
        .iter()
        .filter_map(|anchor| owners.get(anchor.as_str()).copied())
        .filter(|id| seen.insert(*id))
        .collect()
}

impl Catalog {
    pub(crate) fn favorite_anchors(&self) -> rusqlite::Result<Vec<String>> {
        let mut query = self
            .0
            .prepare("SELECT anchor FROM favorites ORDER BY rowid")?;
        let rows = query.query_map([], |row| row.get(0))?;
        rows.collect()
    }

    pub(crate) fn favorite_channels<'a>(
        &self,
        channels: &'a [Channel],
    ) -> rusqlite::Result<Vec<&'a str>> {
        let favorites = self.favorite_anchors()?;
        let wanted = favorites.iter().map(String::as_str).collect();
        Ok(resolve_anchors(
            &anchor_owners(channels, Some(&wanted)),
            &favorites,
        ))
    }

    pub fn personal<'a>(&self, channels: &'a [Channel]) -> rusqlite::Result<PersonalDirectory<'a>> {
        let favorites = self.favorite_anchors()?;
        let mut query = self
            .0
            .prepare("SELECT name FROM personal_groups ORDER BY rowid")?;
        let names = query
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut query = self
            .0
            .prepare("SELECT anchor FROM group_members WHERE name=?1 ORDER BY rowid")?;
        let mut members = Vec::with_capacity(names.len());
        for name in names {
            let anchors = query
                .query_map([&name], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            members.push((name, anchors));
        }
        let wanted: HashSet<_> = favorites
            .iter()
            .chain(members.iter().flat_map(|(_, anchors)| anchors))
            .map(String::as_str)
            .collect();
        let owners = if wanted.is_empty() {
            HashMap::new()
        } else {
            anchor_owners(channels, Some(&wanted))
        };
        let groups = members
            .into_iter()
            .map(|(name, anchors)| Group {
                name,
                channels: resolve_anchors(&owners, &anchors),
            })
            .collect();
        let last = self.last_anchor()?;
        Ok(PersonalDirectory {
            favorites: resolve_anchors(&owners, &favorites),
            groups,
            last_channel: last.and_then(|anchor| {
                channels
                    .iter()
                    .find(|c| !c.adult && c.anchors.contains(&anchor))
                    .map(|channel| channel.id.as_str())
            }),
        })
    }

    pub fn last_anchor(&self) -> rusqlite::Result<Option<String>> {
        self.0
            .query_row(
                "SELECT value FROM preferences WHERE key='last_channel'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
    }

    pub(crate) fn load_nav_layout_overrides(&self) -> crate::directory::NavLayoutOverrides {
        self.0
            .query_row(
                "SELECT value FROM preferences WHERE key='nav_layout_overrides'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub(crate) fn save_nav_layout_overrides(
        &self,
        overrides: &crate::directory::NavLayoutOverrides,
    ) -> rusqlite::Result<()> {
        let raw = serde_json::to_string(overrides).unwrap_or_else(|_| "{}".to_owned());
        self.0.execute(
            "INSERT INTO preferences(key,value) VALUES('nav_layout_overrides',?1)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [raw],
        )?;
        Ok(())
    }

    pub(crate) fn load_hidden_by_pack(&self, pref_key: &str) -> HashMap<String, HashSet<String>> {
        self.0
            .query_row(
                "SELECT value FROM preferences WHERE key=?1",
                [pref_key],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<HashMap<String, Vec<String>>>(&raw).ok())
            .map(|map| {
                map.into_iter()
                    .map(|(k, v)| (k, v.into_iter().collect()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn save_hidden_by_pack(
        &self,
        pref_key: &str,
        hidden: &HashMap<String, HashSet<String>>,
    ) -> rusqlite::Result<()> {
        let serializable: HashMap<&String, Vec<&String>> = hidden
            .iter()
            .filter(|(_, set)| !set.is_empty())
            .map(|(k, set)| {
                let mut sorted: Vec<&String> = set.iter().collect();
                sorted.sort();
                (k, sorted)
            })
            .collect();
        let raw = serde_json::to_string(&serializable).unwrap_or_else(|_| "{}".to_owned());
        self.0.execute(
            "INSERT INTO preferences(key,value) VALUES(?1,?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![pref_key, raw],
        )?;
        Ok(())
    }

    pub fn favorite(&mut self, anchors: &[String], enabled: bool) -> rusqlite::Result<()> {
        self.favorite_sets(std::iter::once(anchors), enabled)
    }

    pub fn favorite_sets<'a>(
        &mut self,
        sets: impl IntoIterator<Item = &'a [String]>,
        enabled: bool,
    ) -> rusqlite::Result<()> {
        let tx = self.0.transaction()?;
        if enabled {
            let mut insert = tx.prepare_cached("INSERT OR IGNORE INTO favorites VALUES (?1)")?;
            for anchors in sets {
                if let Some(anchor) = anchors.first() {
                    insert.execute([anchor])?;
                }
            }
        } else {
            let mut delete = tx.prepare_cached("DELETE FROM favorites WHERE anchor=?1")?;
            for anchor in sets.into_iter().flatten() {
                delete.execute([anchor])?;
            }
        }
        tx.commit()
    }

    pub fn move_favorite(
        &mut self,
        channels: &[Channel],
        id: &str,
        up: bool,
    ) -> rusqlite::Result<()> {
        let mut anchors = self.favorite_anchors()?;
        let owners = anchor_owners(channels, None);
        let order = resolve_anchors(&owners, &anchors);
        let Some(index) = order.iter().position(|channel| *channel == id) else {
            return Ok(());
        };
        let next = if up {
            index.checked_sub(1)
        } else {
            index.checked_add(1)
        };
        let Some(other) = next.and_then(|index| order.get(index)).copied() else {
            return Ok(());
        };
        let (first, second) = if up { (id, other) } else { (other, id) };
        let channel_for = |anchor: &String| owners.get(anchor.as_str()).copied();
        let positions = anchors
            .iter()
            .enumerate()
            .filter_map(|(index, anchor)| {
                matches!(channel_for(anchor), Some(owner) if owner == first || owner == second)
                    .then_some(index)
            })
            .collect::<Vec<_>>();
        let mut reordered = Vec::with_capacity(positions.len());
        for owner in [first, second] {
            reordered.extend(
                anchors
                    .iter()
                    .filter(|anchor| channel_for(anchor) == Some(owner))
                    .cloned(),
            );
        }
        for (position, anchor) in positions.into_iter().zip(reordered) {
            anchors[position] = anchor;
        }
        let tx = self.0.transaction()?;
        tx.execute("DELETE FROM favorites", [])?;
        {
            let mut insert = tx.prepare("INSERT INTO favorites(anchor) VALUES(?1)")?;
            for anchor in anchors {
                insert.execute([anchor])?;
            }
        }
        tx.commit()
    }

    pub fn load_pinned_sources(&self) -> rusqlite::Result<HashMap<String, u32>> {
        let mut query = self
            .0
            .prepare("SELECT anchor, slot FROM channel_source_prefs")?;
        let rows = query.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, u32>(1)?))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (anchor, slot) = row?;
            out.insert(anchor, slot);
        }
        Ok(out)
    }

    pub fn set_pinned_source(
        &mut self,
        anchors: &[String],
        slot: Option<u32>,
    ) -> rusqlite::Result<()> {
        let tx = self.0.transaction()?;
        for anchor in anchors {
            tx.execute("DELETE FROM channel_source_prefs WHERE anchor=?1", [anchor])?;
        }
        if let (Some(slot), Some(anchor)) = (slot, anchors.first()) {
            tx.execute(
                "INSERT OR REPLACE INTO channel_source_prefs(anchor, slot) VALUES (?1, ?2)",
                params![anchor, slot],
            )?;
        }
        tx.commit()
    }

    pub fn load_pinned_engines(
        &self,
    ) -> rusqlite::Result<HashMap<String, crate::playback::Engine>> {
        let mut query = self
            .0
            .prepare("SELECT anchor, engine FROM channel_engine_prefs")?;
        let rows = query.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (anchor, raw) = row?;
            let engine = match raw.as_str() {
                "system" => crate::playback::Engine::System,
                "tvEngine" => crate::playback::Engine::TvEngine,
                _ => continue,
            };
            out.insert(anchor, engine);
        }
        Ok(out)
    }

    pub fn set_pinned_engine(
        &mut self,
        anchors: &[String],
        engine: Option<crate::playback::Engine>,
    ) -> rusqlite::Result<()> {
        let tx = self.0.transaction()?;
        for anchor in anchors {
            tx.execute("DELETE FROM channel_engine_prefs WHERE anchor=?1", [anchor])?;
        }
        if let (Some(engine), Some(anchor)) = (engine, anchors.first()) {
            let name = match engine {
                crate::playback::Engine::System => "system",
                crate::playback::Engine::TvEngine => "tvEngine",
            };
            tx.execute(
                "INSERT OR REPLACE INTO channel_engine_prefs(anchor, engine) VALUES (?1, ?2)",
                params![anchor, name],
            )?;
        }
        tx.commit()
    }

    pub fn create_group(&self, name: &str) -> Result<(), &'static str> {
        if name.trim().is_empty() || name.chars().count() > 80 {
            return Err("invalidGroup");
        }
        let count = self
            .0
            .execute(
                "INSERT OR IGNORE INTO personal_groups VALUES (?1)",
                [name.trim()],
            )
            .map_err(|_| "catalogUnavailable")?;
        if count == 1 {
            Ok(())
        } else {
            Err("duplicateGroup")
        }
    }

    pub fn rename_group(&self, from: &str, to: &str) -> Result<(), &'static str> {
        if to.trim().is_empty() || to.chars().count() > 80 {
            return Err("invalidGroup");
        }
        let count = self
            .0
            .execute(
                "UPDATE OR IGNORE personal_groups SET name=?2 WHERE name=?1",
                params![from, to.trim()],
            )
            .map_err(|_| "catalogUnavailable")?;
        if count == 1 {
            Ok(())
        } else {
            Err("duplicateGroup")
        }
    }

    pub fn remove_group(&self, name: &str) -> rusqlite::Result<()> {
        self.0
            .execute("DELETE FROM personal_groups WHERE name=?1", [name])?;
        Ok(())
    }

    pub fn set_member(
        &mut self,
        name: &str,
        anchors: &[String],
        enabled: bool,
    ) -> rusqlite::Result<()> {
        let tx = self.0.transaction()?;
        if enabled {
            if let Some(anchor) = anchors.first() {
                tx.execute(
                    "INSERT OR IGNORE INTO group_members VALUES (?1, ?2)",
                    params![name, anchor],
                )?;
            }
        } else {
            for anchor in anchors {
                tx.execute(
                    "DELETE FROM group_members WHERE name=?1 AND anchor=?2",
                    params![name, anchor],
                )?;
            }
        }
        tx.commit()
    }

    // Each sample represents three consecutive minutes of live viewing.
    pub(crate) fn record_watch(&self, anchor: &str, now: i64) -> rusqlite::Result<()> {
        let day = now / 86400;
        self.0.execute(
            "DELETE FROM channel_watch WHERE day < ?1 OR day > ?2",
            [day - 29, day],
        )?;
        self.0.execute(
            "INSERT INTO channel_watch VALUES(?1,?2,1,?3)
             ON CONFLICT(day,anchor) DO UPDATE SET samples=samples+1,last_seen=excluded.last_seen",
            params![anchor, day, now],
        )?;
        Ok(())
    }

    pub(crate) fn frequent_channels<'a>(
        &self,
        channels: &'a [Channel],
        now: i64,
    ) -> rusqlite::Result<Vec<&'a str>> {
        let day = now / 86400;
        let mut query = self.0.prepare(
            "SELECT anchor FROM channel_watch WHERE day BETWEEN ?1 AND ?2
             GROUP BY anchor ORDER BY COUNT(*) DESC, SUM(samples) DESC, MAX(last_seen) DESC, anchor"
        )?;
        let anchors = query
            .query_map([day - 29, day], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        if anchors.is_empty() {
            return Ok(Vec::new());
        }
        let wanted = anchors.iter().map(String::as_str).collect();
        let owners = anchor_owners(channels, Some(&wanted));
        Ok(resolve_anchors(&owners, &anchors))
    }

    pub fn remember_channel(&self, anchor: &str) -> rusqlite::Result<bool> {
        let changed = self.0.execute(
            "INSERT INTO preferences VALUES ('last_channel', ?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE value IS NOT excluded.value",
            [anchor],
        )?;
        Ok(changed != 0)
    }
}
