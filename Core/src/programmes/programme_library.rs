use crate::{
    catalog::Catalog,
    programme_rules::{Target, fold, valid_label},
};
use chrono::{DateTime, Datelike, Timelike};
use chrono_tz::Tz;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Frequency {
    Daily,
    Weekdays,
    Weekly,
    Seasonal,
    Irregular,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Schedule {
    zone: String,
    frequency: Frequency,
    weekdays: BTreeSet<u8>,
    minute: Option<i32>,
    duration: Option<i64>,
    channels: BTreeSet<String>,
}

impl Schedule {
    fn validate(&mut self) -> Result<(), &'static str> {
        if self.zone.parse::<Tz>().is_err()
            || self.weekdays.iter().any(|d| !(1..=7).contains(d))
            || self.minute.is_some_and(|m| !(0..1440).contains(&m))
            || self.duration.is_some_and(|d| !(1..=1440).contains(&d))
            || self.channels.len() > 256
        {
            return Err("invalidSchedule");
        }
        match self.frequency {
            Frequency::Daily => self.weekdays = (1..=7).collect(),
            Frequency::Weekdays => self.weekdays = (2..=6).collect(),
            _ => {}
        }
        Ok(())
    }

    pub fn includes(&self, channel: &str) -> bool {
        self.channels.is_empty() || self.channels.contains(channel)
    }
    pub fn accepts(&self, channel: &str, start: i64, stop: Option<i64>) -> bool {
        if !self.includes(channel) {
            return false;
        }
        if let Some(duration) = self.duration {
            if !stop.is_some_and(|end| {
                ((duration - 10).max(1) * 60..=(duration + 10).min(1440) * 60)
                    .contains(&end.saturating_sub(start))
            }) {
                return false;
            }
        }
        let (Ok(zone), Some(time)) = (self.zone.parse::<Tz>(), DateTime::from_timestamp(start, 0))
        else {
            return false;
        };
        let local = time.with_timezone(&zone);
        let mut day = local.weekday().number_from_sunday() as u8;
        if let Some(minute) = self.minute {
            let m = (local.hour() * 60 + local.minute()) as i32;
            let lower = (minute + 1430) % 1440;
            if (m - lower).rem_euclid(1440) > 20 {
                return false;
            }
            if m < lower {
                day = if day == 1 { 7 } else { day - 1 };
            }
        }
        self.weekdays.is_empty() || self.weekdays.contains(&day)
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preference {
    pub followed: bool,
    pub blocked: bool,
    pub groups: BTreeSet<String>,
    pub schedule: Option<Schedule>,
}

#[derive(Default)]
pub(crate) struct Library {
    groups: BTreeSet<String>,
    pub items: HashMap<String, Preference>,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase")]
pub(crate) enum Edit {
    Follow {
        id: String,
        enabled: bool,
    },
    Block {
        id: String,
        enabled: bool,
    },
    Assign {
        id: String,
        name: String,
        enabled: bool,
    },
    Schedule {
        id: String,
        value: Option<Schedule>,
    },
    Create {
        name: String,
    },
    Rename {
        name: String,
        value: String,
    },
    Delete {
        name: String,
    },
}

impl Library {
    pub fn read(catalog: &Catalog) -> Result<Self, &'static str> {
        let mut result = Self::default();
        let mut stmt = catalog
            .0
            .prepare("SELECT id,document FROM programme_preferences")
            .map_err(storage)?;
        for pair in stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(storage)?
        {
            let (id, doc) = pair.map_err(storage)?;
            if id.is_empty() {
                result.groups = serde_json::from_str(&doc).map_err(|_| "programmeStorage")?;
            } else {
                result.items.insert(
                    id,
                    serde_json::from_str(&doc).map_err(|_| "programmeStorage")?,
                );
            }
        }
        Ok(result)
    }

    pub fn list<'a>(
        &self,
        targets: impl Iterator<Item = &'a Target>,
        text: &str,
        offset: usize,
        version: u64,
    ) -> Value {
        let needle = fold(text.trim());
        let mut entries: Vec<_> = targets
            .filter(|t| needle.is_empty() || fold(&t.name).contains(&needle))
            .collect();
        self.page(&mut entries, offset, version)
    }

    pub fn selection<'a>(
        &self,
        targets: impl Iterator<Item = &'a Target>,
        category: Option<&str>,
        offset: usize,
        version: u64,
        followed_only: bool,
    ) -> Value {
        if category.is_none() && !followed_only {
            let mut counts = BTreeMap::new();
            for target in targets {
                *counts.entry(target.category.trim()).or_insert(0usize) += 1;
            }
            let categories: Vec<_> = counts
                .into_iter()
                .map(|(name, count)| json!({"name":name,"count":count}))
                .collect();
            return json!({"groups":self.groups,"rows":[],"total":0,"version":version,"categories":categories});
        }
        let mut entries: Vec<_> = targets
            .filter(|target| category.is_none_or(|value| target.category.trim() == value))
            .collect();
        self.page(&mut entries, offset, version)
    }

    fn page(&self, entries: &mut [&Target], offset: usize, version: u64) -> Value {
        entries.sort_unstable_by_key(|t| (&t.name, &t.id));
        let rows: Vec<_> = entries
            .iter()
            .skip(offset)
            .take(50)
            .map(|t| json!({"target":t,"preference":self.items.get(&t.id)}))
            .collect();
        json!({"groups":self.groups,"rows":rows,"total":entries.len(),"version":version})
    }

    pub fn edit(
        &mut self,
        catalog: &mut Catalog,
        targets: &HashMap<String, Target>,
        edit: Edit,
    ) -> Result<(), &'static str> {
        let invalid = "invalidProgrammePreference";
        let tx = catalog.0.transaction().map_err(storage)?;
        let mut changed = BTreeSet::new();
        match edit {
            Edit::Create { name } => {
                if !valid_label(&name) || self.groups.len() >= 100 || !self.groups.insert(name) {
                    return Err(invalid);
                }
            }
            Edit::Rename { name, value } => {
                if !valid_label(&value)
                    || !self.groups.remove(&name)
                    || !self.groups.insert(value.clone())
                {
                    return Err(invalid);
                }
                for (id, p) in &mut self.items {
                    if p.groups.remove(&name) {
                        p.groups.insert(value.clone());
                        changed.insert(id.clone());
                    }
                }
            }
            Edit::Delete { name } => {
                if !self.groups.remove(&name) {
                    return Err(invalid);
                }
                for (id, p) in &mut self.items {
                    if p.groups.remove(&name) {
                        changed.insert(id.clone());
                    }
                }
            }
            action => {
                let id = match &action {
                    Edit::Follow { id, .. }
                    | Edit::Block { id, .. }
                    | Edit::Assign { id, .. }
                    | Edit::Schedule { id, .. } => id.clone(),
                    _ => unreachable!(),
                };
                if !targets.contains_key(&id) {
                    return Err("staleProgramme");
                }
                let pref = self.items.entry(id.clone()).or_default();
                match action {
                    Edit::Follow { enabled, .. } => pref.followed = enabled,
                    Edit::Block { enabled, .. } => pref.blocked = enabled,
                    Edit::Assign { name, enabled, .. } => {
                        if !self.groups.contains(&name) {
                            return Err(invalid);
                        }
                        if enabled {
                            pref.groups.insert(name);
                        } else {
                            pref.groups.remove(&name);
                        }
                    }
                    Edit::Schedule { mut value, .. } => {
                        if let Some(s) = value.as_mut() {
                            s.validate()?;
                        }
                        pref.schedule = value;
                    }
                    _ => unreachable!(),
                }
                changed.insert(id);
            }
        }
        let save = |id: &str, value: Value| {
            tx.execute(
                "INSERT OR REPLACE INTO programme_preferences VALUES(?1,?2)",
                params![id, value.to_string()],
            )
            .map_err(storage)
        };
        save("", json!(self.groups))?;
        for id in changed {
            save(&id, json!(self.items[&id]))?;
        }
        tx.commit().map_err(storage)
    }
}
fn storage(_: rusqlite::Error) -> &'static str {
    "programmeStorage"
}
