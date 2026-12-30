use super::{GuideStore, database_error};
use crate::catalog::Channel;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const REGULAR_REFRESH_AGE: i64 = 7_200;

fn regularly_due(checked: Option<i64>, now: i64) -> bool {
    checked.is_none_or(|last| now.saturating_sub(last) >= REGULAR_REFRESH_AGE)
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Validation {
    pub checked: i64,
    pub etag: Option<String>,
    pub modified: Option<String>,
}

impl GuideStore {
    pub(crate) fn playback_due(
        &self,
        candidates: &[u32],
        now: i64,
    ) -> Result<Vec<u32>, &'static str> {
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let mut query = self
            .0
            .prepare_cached(
                "SELECT checked FROM feeds JOIN guide_policy ON guide_policy.feed=id
             LEFT JOIN guide_checks ON guide_checks.feed=id
             WHERE id=?1 AND enabled AND COALESCE(automatic,1)",
            )
            .map_err(database_error)?;
        let mut seen = HashSet::new();
        let mut due = Vec::new();
        for &id in candidates.iter().filter(|&&id| seen.insert(id)) {
            let checked = query
                .query_row([id], |row| row.get::<_, Option<i64>>(0))
                .optional()
                .map_err(database_error)?;
            if checked.is_some_and(|last| regularly_due(last, now)) {
                due.push(id);
            }
        }
        Ok(due)
    }

    #[cfg(test)]
    pub fn due(
        &self,
        channels: &[Channel],
        now: i64,
        editorial: Option<&crate::programme_preferences::Editorial>,
    ) -> Result<Vec<u32>, &'static str> {
        self.due_with(channels, now, || editorial)
    }

    pub fn due_with<'a>(
        &self,
        channels: &[Channel],
        now: i64,
        load_editorial: impl FnOnce() -> Option<&'a crate::programme_preferences::Editorial>,
    ) -> Result<Vec<u32>, &'static str> {
        let _snapshot = self.0.unchecked_transaction().map_err(database_error)?;
        let feeds = self.feeds()?;
        // Only the early (one to two hour) check needs programme discovery.
        let editorial = if feeds.iter().any(|f| {
            f.enabled
                && f.automatic
                && f.checked
                    .is_some_and(|t| (3600..REGULAR_REFRESH_AGE).contains(&now.saturating_sub(t)))
        }) {
            load_editorial()
        } else {
            None
        };
        let plans = super::events::active(editorial, now);
        let minimum_age = if plans.is_empty() {
            REGULAR_REFRESH_AGE
        } else {
            3600
        };
        let eligible: Vec<_> = feeds
            .iter()
            .filter(|f| {
                f.enabled
                    && f.automatic
                    && f.checked
                        .is_none_or(|t| now.saturating_sub(t) >= minimum_age)
            })
            .collect();
        if eligible.is_empty() {
            return Ok(vec![]);
        }
        // Unseeded feeds cannot prove usage yet. Other ordinary feeds only
        // need one positive match, so avoid scanning the remaining channels.
        let unseeded = |f: &super::Feed| f.airings == 0 && f.checked.is_none();
        let mut waiting: HashSet<_> = eligible
            .iter()
            .filter(|feed| regularly_due(feed.checked, now) && !unseeded(feed))
            .map(|feed| feed.id)
            .collect();
        let mut extra = HashSet::new();
        if !waiting.is_empty() || !plans.is_empty() {
            let version = self.version()?;
            let index = self.station_index(version)?;
            for channel in channels {
                if plans.is_empty() && waiting.is_empty() {
                    break;
                }
                if !channel
                    .lines
                    .iter()
                    .any(|line| !line.address.trim().is_empty())
                {
                    continue;
                }
                // Independent fallbacks fill holes even if the primary is still present.
                let (kind, keys) = index.schedule_selection(channel);
                for key in &keys {
                    if !index.owners.contains_key(&key.feed)
                        && index.stations[*key].namespace.is_empty()
                    {
                        waiting.remove(&key.feed);
                    }
                }
                if let Some(&k) = keys.first() {
                    waiting.remove(&k.feed);
                    if !plans.is_empty()
                        && !extra.contains(&k.feed)
                        && let Some(feed) = eligible.iter().find(|f| {
                            f.id == k.feed
                                && f.checked
                                    .is_some_and(|t| now.saturating_sub(t) < REGULAR_REFRESH_AGE)
                        })
                        && let Some(editorial) = editorial
                        && super::events::needs_check(
                            &self.0,
                            channel,
                            k,
                            &feed.namespace,
                            editorial,
                            &plans,
                            now,
                        )?
                    {
                        extra.insert(k.feed);
                    }
                }
                if kind == "missing" {
                    for key in channel
                        .anchors
                        .iter()
                        .filter_map(|anchor| index.manual.get(anchor))
                    {
                        waiting.remove(&key.feed);
                    }
                }
            }
            self.retain_index(version, index);
        }
        let mut due: Vec<_> = eligible
            .into_iter()
            .filter(|f| {
                // A restored feed has no stations yet, so binding cannot establish usage.
                unseeded(f)
                    || extra.contains(&f.id)
                    || (regularly_due(f.checked, now) && !waiting.contains(&f.id))
            })
            .map(|f| f.id)
            .collect();
        // Stable ordering, without changing eligibility or the number of requests.
        if due.len() > 1 {
            let mut scores = std::collections::HashMap::new();
            let mut q = self
                .0
                .prepare("SELECT feed,samples,changes FROM guide_activity WHERE samples>=3")
                .map_err(database_error)?;
            let mut rows = q.query([]).map_err(database_error)?;
            while let Some(r) = rows.next().map_err(database_error)? {
                let samples: u32 = r.get(1).map_err(database_error)?;
                let changes: u32 = r.get(2).map_err(database_error)?;
                scores.insert(
                    r.get::<_, u32>(0).map_err(database_error)?,
                    changes.count_ones() * 1000 / samples,
                );
            }
            if due.iter().all(|id| scores.contains_key(id)) {
                due.sort_by_key(|id| std::cmp::Reverse(scores[id]));
            }
        }
        Ok(due)
    }

    pub fn automatic(&self, id: u32, enabled: bool) -> Result<(), &'static str> {
        let changed = self
            .0
            .execute(
                "INSERT INTO guide_checks(feed,automatic) SELECT id,?2 FROM feeds WHERE id=?1
            ON CONFLICT(feed) DO UPDATE SET automatic=excluded.automatic",
                params![id, enabled],
            )
            .map_err(database_error)?;
        if changed == 0 {
            return Err("staleGuideSource");
        }
        Ok(())
    }

    pub fn unchanged(
        &self,
        id: u32,
        revision: u64,
        validation: Validation,
    ) -> Result<(), &'static str> {
        let tx = self.0.unchecked_transaction().map_err(database_error)?;
        let changed=tx.execute("UPDATE guide_checks SET checked=?3,etag=COALESCE(?4,etag),modified=COALESCE(?5,modified), failed=0
            WHERE feed=?1 AND (etag IS NOT NULL OR modified IS NOT NULL)
            AND EXISTS(SELECT 1 FROM feeds WHERE id=?1 AND revision=?2)
            AND EXISTS(SELECT 1 FROM stations WHERE feed=?1) AND EXISTS(SELECT 1 FROM airings WHERE feed=?1)",
            params![id,revision,validation.checked,validation.etag,validation.modified]).map_err(database_error)?;
        if changed == 0 {
            return Err("staleGuideSource");
        }
        super::horizon::record(&tx, id, validation.checked, false)?;
        tx.commit().map_err(database_error)
    }

    pub fn failed(&self, id: u32, revision: u64) -> Result<(), &'static str> {
        self.0.execute("INSERT INTO guide_checks(feed,failed) SELECT id,1 FROM feeds WHERE id=?1 AND revision=?2
               ON CONFLICT(feed) DO UPDATE SET failed=1",params![id,revision]).map_err(database_error)?;
        Ok(())
    }
}
