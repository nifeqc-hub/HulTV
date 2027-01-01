use crate::{
    catalog::Catalog,
    programme_rules::{self, Evidence, Matcher, Target},
};
use rusqlite::params;
use serde::Serialize;
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

#[derive(Clone, Hash, PartialEq, Eq)]
pub(crate) struct Subject {
    pub slot: u32,
    pub anchor: String,
    pub title: String,
}

#[derive(Serialize)]
pub(crate) struct Recognition {
    pub target: Target,
    pub manual: bool,
    pub featured: bool,
    pub followed: bool,
    pub groups: BTreeSet<String>,
    pub category_overridden: bool,
}

pub(crate) struct Editorial {
    matchers: Vec<Matcher>,
    pub(crate) rules_enabled: bool,
    ordinary_rules: bool,
    // Only automatic title-only decisions, including misses. Never retain airing data.
    nearby: HashMap<String, Option<String>>,
    observed: BTreeSet<String>,
    observed_version: Option<(u64, u64)>,
    pub collection_scan: Option<i64>,
    corrections: HashMap<Subject, String>,
    categories: HashMap<String, String>,
    hidden_targets: std::collections::HashSet<String>,
    pub targets: HashMap<String, Target>,
    pub library: crate::programme_library::Library,
}

// Keep the cache local to a single projection or guide scan. Both count and
// retained text bytes are bounded, even for a guide containing only unique titles.
const MAX_TITLES: usize = 128;
const MAX_TITLE_BYTES: usize = 512;

struct Title<'a> {
    folded: String,
    key: String,
    automatic: OnceCell<Option<&'a Target>>,
    builtin: OnceCell<Option<&'static Target>>,
    station_hit: std::cell::Cell<Option<(u128, Option<&'static Target>)>>,
}

pub(crate) struct Batch<'a> {
    editorial: &'a Editorial,
    title_only: bool,
    titles: HashMap<Box<str>, Title<'a>>,
    scratch: Option<Title<'a>>,
}

pub(crate) struct Airing<'row, 'a> {
    editorial: &'a Editorial,
    title_only: bool,
    title: &'row Title<'a>,
    pub evidence: Evidence<'row>,
}

impl<'a> Batch<'a> {
    pub fn prepare<'row>(
        &'row mut self,
        raw: &str,
        subtitle: &'row str,
        description: &'row str,
    ) -> Airing<'row, 'a> {
        self.scratch = None;
        if !self.titles.contains_key(raw) {
            let folded = programme_rules::fold(raw);
            let key = programme_rules::folded_title_key(&folded);
            let cacheable = raw.len() + folded.capacity() + key.capacity() <= MAX_TITLE_BYTES;
            let title = Title {
                folded,
                key,
                automatic: OnceCell::new(),
                builtin: OnceCell::new(),
                station_hit: std::cell::Cell::new(None),
            };
            if self.title_only
                && let Some(hit) = self.editorial.nearby.get(raw)
            {
                let target = hit.as_ref().and_then(|id| self.editorial.targets.get(id));
                let _ = title.automatic.set(target);
            }
            if cacheable {
                if self.titles.len() == MAX_TITLES {
                    self.titles.clear();
                }
                self.titles.insert(raw.into(), title);
            } else {
                self.scratch = Some(title);
            }
        }
        let title = self.titles.get(raw).or(self.scratch.as_ref()).unwrap();
        Airing {
            editorial: self.editorial,
            title_only: self.title_only,
            title,
            evidence: Evidence::new(&title.folded, subtitle, description),
        }
    }
}

impl<'a> Airing<'_, 'a> {
    // A prior automatic result is evidence only for the exact same raw title
    // under title-only rules. Manual overrides are still checked per origin.
    pub fn reuse_automatic(&self, target: Option<&'a Target>) {
        debug_assert!(self.title_only);
        let _ = self.title.automatic.set(target);
    }

    pub fn key(&self) -> &str {
        &self.title.key
    }

    // Neither the source-scoped correction nor the resulting user preferences
    // are cached. A context-sensitive pack can change the answer on every row.
    pub fn matched(&self, subject: &Subject, folded_name: &str) -> Option<(&'a Target, bool)> {
        self.match_station(
            subject,
            folded_name,
            crate::builtin::station_group(folded_name),
            false,
        )
    }

    pub fn match_station(
        &self,
        subject: &Subject,
        folded_name: &str,
        station: u128,
        curated_only: bool,
    ) -> Option<(&'a Target, bool)> {
        self.match_station_ref(
            subject.slot,
            &subject.anchor,
            &subject.title,
            folded_name,
            station,
            curated_only,
        )
    }

    pub fn match_station_ref(
        &self,
        slot: u32,
        anchor: &str,
        title: &str,
        folded_name: &str,
        station: u128,
        curated_only: bool,
    ) -> Option<(&'a Target, bool)> {
        let ed = self.editorial;
        if !ed.rules_enabled {
            return None;
        }
        if !ed.corrections.is_empty() {
            let subject = Subject {
                slot,
                anchor: anchor.to_owned(),
                title: title.to_owned(),
            };
            if let Some(target) = ed
                .corrections
                .get(&subject)
                .and_then(|id| ed.targets.get(id))
            {
                return Some((target, true));
            }
        }
        let from_user = || {
            ed.matchers
                .iter()
                .find_map(|matcher| matcher.resolve(&self.evidence, folded_name, station))
        };
        let user = if self.title_only {
            *self.title.automatic.get_or_init(from_user)
        } else {
            from_user()
        };
        // Only the user title-only result is reusable across stations. Even a prior
        // miss on a different channel says nothing about this station's schedule.
        user.or_else(|| {
            if !ed.ordinary_rules {
                return None;
            }
            // Duplicate routes frequently carry the same title on the same station.
            // Only reuse the scoped built-in hit or miss, after corrections and user rules.
            if let Some((key, hit)) = self.title.station_hit.get()
                && key == station
            {
                return hit;
            }
            let hit = crate::builtin::curated(station, &self.title.folded);
            self.title.station_hit.set(Some((station, hit)));
            hit
        })
        .or_else(|| {
            if curated_only || !ed.ordinary_rules {
                return None;
            }
            *self
                .title
                .builtin
                .get_or_init(|| crate::builtin::programme(&self.title.folded))
        })
        .map(|target| (target, false))
    }

    pub fn target_id(&self, subject: &Subject, folded_name: &str) -> Option<&'a str> {
        self.matched(subject, folded_name)
            .map(|(target, _)| target.id.as_str())
    }

    pub fn target_id_ref(
        &self,
        slot: u32,
        anchor: &str,
        title: &str,
        folded_name: &str,
    ) -> Option<&'a str> {
        self.match_station_ref(
            slot,
            anchor,
            title,
            folded_name,
            crate::builtin::station_group(folded_name),
            false,
        )
        .map(|(target, _)| target.id.as_str())
    }
}

// Match each source independently, then share the immutable display result.
// This index is dropped at the end of projection. A page only retains its hits.
pub(crate) struct Recognitions<'a> {
    editorial: &'a Editorial,
    hits: HashMap<(&'a str, bool), Arc<Recognition>>,
}

impl<'a> Recognitions<'a> {
    pub fn new(editorial: &'a Editorial) -> Self {
        Self {
            editorial,
            hits: HashMap::new(),
        }
    }

    pub fn for_airing(&mut self, target: &'a Target, manual: bool, raw: &str) -> Arc<Recognition> {
        let key = (target.id.as_str(), manual);
        let builtin = crate::builtin::is_programme(key.0);
        // Different raw aliases may resolve to the same built-in ID. Keep only
        // the latest spelling here, without modifying any previously emitted row.
        if let Some(hit) = self.hits.get(&key)
            && (!builtin || hit.target.name == raw)
        {
            return Arc::clone(hit);
        }
        let mut target = target.clone();
        if builtin {
            raw.clone_into(&mut target.name);
        }
        let category = self.editorial.categories.get(&target.id);
        if let Some(category) = category {
            target.category = category.as_str().into();
        }
        let pref = self.editorial.library.items.get(&target.id);
        let hit = Arc::new(Recognition {
            followed: pref.is_some_and(|p| p.followed),
            groups: pref.map(|p| p.groups.clone()).unwrap_or_default(),
            featured: target.id.starts_with("featured:"),
            target,
            manual,
            category_overridden: category.is_some(),
        });
        self.hits.insert(key, Arc::clone(&hit));
        hit
    }
}

impl Editorial {
    pub fn visible(&self, target: &str, channel: &str, start: i64, stop: Option<i64>) -> bool {
        if self.hidden_targets.contains(target) {
            return false;
        }
        self.visible_ignoring_pack_hidden(target, channel, start, stop)
    }

    pub fn visible_ignoring_pack_hidden(
        &self,
        target: &str,
        channel: &str,
        start: i64,
        stop: Option<i64>,
    ) -> bool {
        !self.library.items.get(target).is_some_and(|p| {
            p.blocked
                || p.schedule
                    .as_ref()
                    .is_some_and(|s| !s.accepts(channel, start, stop))
        })
    }

    pub fn category<'a>(&'a self, target: &'a Target) -> &'a str {
        self.categories
            .get(&target.id)
            .map_or(&target.category, String::as_str)
    }

    pub fn read(catalog: &Catalog) -> Result<Self, &'static str> {
        Self::with_matchers(catalog, catalog.programme_matchers()?)
    }

    pub fn reload_personal(self, catalog: &Catalog) -> Result<Self, &'static str> {
        Self::with_matchers(catalog, self.matchers)
    }

    fn with_matchers(catalog: &Catalog, matchers: Vec<Matcher>) -> Result<Self, &'static str> {
        let mut targets: HashMap<_, _> = matchers
            .iter()
            .flat_map(|matcher| matcher.targets())
            .cloned()
            .chain(crate::builtin::programmes().cloned())
            .map(|target| (target.id.clone(), target))
            .collect();
        let db = &catalog.0;
        let mut statement = db
            .prepare("SELECT slot,anchor,title,target FROM programme_corrections")
            .map_err(db_error)?;
        let corrections = statement
            .query_map([], |row| {
                Ok((
                    Subject {
                        slot: row.get(0)?,
                        anchor: row.get(1)?,
                        title: row.get(2)?,
                    },
                    row.get(3)?,
                ))
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)?;
        let mut statement = db
            .prepare("SELECT id,name,category FROM featured_programmes")
            .map_err(db_error)?;
        for row in statement
            .query_map([], |row| {
                Ok(Target {
                    id: format!("featured:{}", row.get::<_, i64>(0)?),
                    name: row.get(1)?,
                    category: row.get::<_, String>(2)?.into(),
                    language: None,
                    resources: Default::default(),
                    hide_description: false,
                    is_event: false,
                    discovery: None,
                })
            })
            .map_err(db_error)?
        {
            let row = row.map_err(db_error)?;
            targets.insert(row.id.clone(), row);
        }
        let mut statement = db
            .prepare("SELECT id,category FROM programme_categories")
            .map_err(db_error)?;
        let categories = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)?;
        let rules_enabled = catalog.programme_rules_enabled()?;
        let mut hidden_targets = std::collections::HashSet::new();
        for (pack_id, rule_ids) in catalog.load_hidden_by_pack("hidden_programmes_by_pack") {
            let owner = if pack_id.is_empty() {
                crate::builtin::PACK
            } else {
                pack_id.as_str()
            };
            for rid in rule_ids {
                hidden_targets.insert(format!("programme:{owner}/{rid}"));
            }
        }
        Ok(Self {
            library: crate::programme_library::Library::read(catalog)?,
            matchers,
            rules_enabled,
            ordinary_rules: rules_enabled && catalog.ordinary_programme_rules_enabled()?,
            nearby: HashMap::new(),
            observed: BTreeSet::new(),
            observed_version: None,
            collection_scan: None,
            corrections,
            categories,
            hidden_targets,
            targets,
        })
    }

    pub fn can_match_channel(&self, channel: &crate::catalog::Channel) -> bool {
        self.rules_enabled
            && (!self.corrections.is_empty()
                || channel.programme_origins.iter().any(|o| {
                    (self.ordinary_rules && crate::builtin::has_collection(o.station_group))
                        || self
                            .matchers
                            .iter()
                            .any(|matcher| matcher.can_match_station(o.station_group))
                }))
    }

    pub fn observed(&self, version: (u64, u64)) -> bool {
        self.observed_version == Some(version)
    }

    pub fn observe(&mut self, version: (u64, u64), items: &[crate::programmes::Programme]) {
        if self.observed_version != Some(version) {
            for id in &self.observed {
                if let Some(target) = self.targets.get_mut(id) {
                    target.name.clear();
                }
            }
            self.observed.clear();
            self.collection_scan = None;
            self.observed_version = Some(version);
        }
        for recognition in items.iter().filter_map(|p| p.recognition.as_ref()) {
            let id = &recognition.target.id;
            if crate::builtin::is_programme(id) && !self.observed.contains(id) {
                if let Some(target) = self.targets.get_mut(id) {
                    target.name.clone_from(&recognition.target.name);
                    self.observed.insert(id.clone());
                }
            }
        }
    }

    pub fn followed_targets(&self) -> impl Iterator<Item = &Target> {
        self.targets.values().filter(|target| {
            self.library
                .items
                .get(&target.id)
                .is_some_and(|entry| entry.followed)
        })
    }

    pub fn library_targets(&self, version: Option<(u64, u64)>) -> impl Iterator<Item = &Target> {
        self.targets.values().filter(move |target| {
            !crate::builtin::is_programme(&target.id)
                || (self.observed_version == version && self.observed.contains(&target.id))
        })
    }

    pub fn title_only(&self) -> bool {
        self.matchers.iter().all(Matcher::title_only)
    }

    pub fn clear_nearby(&mut self) {
        self.nearby = HashMap::new();
    }

    pub fn prepare_nearby(&mut self, titles: Vec<String>) -> usize {
        let mut next = HashMap::new();
        let mut matched = 0;
        if self.title_only() {
            for title in titles {
                if next.contains_key(&title) {
                    continue;
                }
                let result = self.nearby.remove(&title).unwrap_or_else(|| {
                    matched += 1;
                    let folded = programme_rules::fold(&title);
                    let evidence = Evidence::new(&folded, "", "");
                    self.matchers
                        .iter()
                        .find_map(|m| m.resolve(&evidence, "", 0))
                        .map(|t| t.id.clone())
                });
                next.insert(title, result);
            }
        }
        self.nearby = next;
        matched
    }

    pub fn batch(&self) -> Batch<'_> {
        Batch {
            editorial: self,
            title_only: self.title_only(),
            titles: HashMap::new(),
            scratch: None,
        }
    }

    pub fn has_manual(&self, subject: &Subject) -> bool {
        self.corrections.contains_key(subject)
    }

    pub fn knows(&self, id: &str) -> bool {
        self.targets.get(id).is_some_and(|t| !t.name.is_empty())
    }

    pub fn options(
        &self,
        title: &str,
        channel_targets: &BTreeSet<String>,
        search: &str,
    ) -> Vec<&Target> {
        let title = programme_rules::title_key(title);
        let search = programme_rules::fold(search);
        let mut matches: Vec<_> = self
            .targets
            .values()
            .filter_map(|target| {
                if target.name.is_empty() {
                    return None;
                }
                let name = programme_rules::fold(&target.name);
                if !search.is_empty() && !name.contains(&search) {
                    return None;
                }
                let name = programme_rules::folded_title_key(&name);
                let score = if name == title {
                    10_000
                } else {
                    let direct = (!name.is_empty()
                        && !title.is_empty()
                        && (name.contains(&title) || title.contains(&name)))
                        as usize
                        * 2_000;
                    direct
                        + name
                            .chars()
                            .zip(title.chars())
                            .take_while(|(a, b)| a == b)
                            .count()
                            * 20
                };
                if crate::builtin::is_programme(&target.id)
                    && search.is_empty()
                    && score < 2000
                    && !channel_targets.contains(&target.id)
                {
                    return None;
                }
                Some((channel_targets.contains(&target.id), score, target))
            })
            .collect();
        matches.sort_unstable_by(|left, right| {
            (right.0, right.1)
                .cmp(&(left.0, left.1))
                .then_with(|| left.2.id.cmp(&right.2.id))
        });
        matches
            .into_iter()
            .take(if search.is_empty() { 8 } else { 40 })
            .map(|(_, _, target)| target)
            .collect()
    }

    pub fn category_names(&self) -> BTreeSet<&str> {
        self.targets
            .values()
            .map(|target| target.category.as_ref())
            .chain(self.categories.values().map(String::as_str))
            .collect()
    }
}

fn db_error(_: rusqlite::Error) -> &'static str {
    "programmeStorage"
}

fn put(tx: &rusqlite::Connection, subject: &Subject, target: &str) -> Result<(), &'static str> {
    if subject.title.is_empty() {
        return Err("invalidProgrammeCorrection");
    }
    tx.execute(
        "INSERT INTO programme_corrections VALUES (?1,?2,?3,?4)
         ON CONFLICT(slot,anchor,title) DO UPDATE SET target=excluded.target",
        params![subject.slot, subject.anchor, subject.title, target],
    )
    .map_err(db_error)?;
    Ok(())
}

impl Catalog {
    pub fn set_programme_correction(
        &self,
        subject: &Subject,
        target: Option<&str>,
    ) -> Result<(), &'static str> {
        if let Some(target) = target {
            return put(&self.0, subject, target);
        }
        self.0
            .execute(
                "DELETE FROM programme_corrections WHERE slot=?1 AND anchor=?2 AND title=?3",
                params![subject.slot, subject.anchor, subject.title],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn feature_programme(
        &mut self,
        subject: &Subject,
        title: &str,
        category: &str,
    ) -> Result<(), &'static str> {
        if title.is_empty() || !programme_rules::valid_label(category) {
            return Err("invalidProgrammeCorrection");
        }
        let tx = self.0.transaction().map_err(db_error)?;
        tx.execute(
            "INSERT INTO featured_programmes(name,category) VALUES (?1,?2)",
            params![title, category],
        )
        .map_err(db_error)?;
        put(
            &tx,
            subject,
            &format!("featured:{}", tx.last_insert_rowid()),
        )?;
        tx.commit().map_err(db_error)
    }

    pub fn remove_featured_programme(&mut self, id: &str) -> Result<(), &'static str> {
        let number = id
            .strip_prefix("featured:")
            .and_then(|number| number.parse::<i64>().ok())
            .ok_or("invalidProgrammeCorrection")?;
        let tx = self.0.transaction().map_err(db_error)?;
        tx.execute("DELETE FROM featured_programmes WHERE id=?1", [number])
            .map_err(db_error)?;
        tx.execute("DELETE FROM programme_corrections WHERE target=?1", [id])
            .map_err(db_error)?;
        tx.execute("DELETE FROM programme_preferences WHERE id=?1", [id])
            .map_err(db_error)?;
        tx.execute("DELETE FROM programme_categories WHERE id=?1", [id])
            .map_err(db_error)?;
        tx.commit().map_err(db_error)
    }

    pub fn set_programme_category(
        &self,
        id: &str,
        value: Option<&str>,
    ) -> Result<(), &'static str> {
        if let Some(category) = value {
            if !programme_rules::valid_label(category) {
                return Err("invalidProgrammeCorrection");
            }
            self.0.execute(
                "INSERT INTO programme_categories VALUES (?1,?2) ON CONFLICT(id) DO UPDATE SET category=excluded.category",
                params![id, category],
            ).map_err(db_error)?;
        } else {
            self.0
                .execute("DELETE FROM programme_categories WHERE id=?1", [id])
                .map_err(db_error)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../tests/matching.rs"]
mod matching_tests;
