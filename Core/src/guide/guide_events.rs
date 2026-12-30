// Discovery only shortens the validation interval of an existing guide.
use super::{StationKey, database_error};
use crate::{
    catalog::Channel,
    programme_preferences::{Editorial, Subject},
};
use chrono::{DateTime, Datelike, Months, NaiveDate, TimeZone};
use chrono_tz::Tz;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Window {
    start: i64,
    end: i64,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Cycle {
    modulus_years: i32,
    remainder: i32,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct DiscoveryPlan {
    namespace: String,
    stations: Vec<String>,
    zone: String,
    #[serde(default)]
    months: Vec<u32>,
    interval_years: Option<i32>,
    anchor_year: Option<i32>,
    #[serde(default)]
    excluded_years: Vec<i32>,
    #[serde(default)]
    excluded_year_cycles: Vec<Cycle>,
    confirmed: Option<Window>,
    cadence_hours: Option<u32>,
    active_hours: Option<u32>,
}
impl DiscoveryPlan {
    pub fn valid(&self) -> bool {
        let label = |s: &str| {
            !s.is_empty() && s.trim() == s && s.len() <= 512 && !s.contains(char::is_control)
        };
        label(&self.namespace)
            && self.namespace.chars().count() <= 120
            && (1..=64).contains(&self.stations.len())
            && self.stations.iter().all(|s| label(s))
            && self.zone.parse::<Tz>().is_ok()
            && self.months.len() <= 12
            && self.months.iter().all(|m| (1..=12).contains(m))
            && (1..=100).contains(&self.interval_years.unwrap_or(1))
            && (self.interval_years.unwrap_or(1) == 1 || self.anchor_year.is_some())
            && (1..=9999).contains(&self.anchor_year.unwrap_or(1))
            && self.excluded_years.len() <= 128
            && self.excluded_year_cycles.len() <= 32
            && self
                .excluded_year_cycles
                .iter()
                .all(|c| (1..=100).contains(&c.modulus_years))
            && self.confirmed.as_ref().is_none_or(|w| {
                w.start > 0 && w.end >= w.start && DateTime::from_timestamp(w.end, 0).is_some()
            })
            && [self.cadence_hours, self.active_hours]
                .into_iter()
                .flatten()
                .all(|h| (1..=8760).contains(&h))
    }
    fn eligible(&self, date: NaiveDate) -> bool {
        let y = date.year();
        (self.months.is_empty() || self.months.contains(&date.month()))
            && (y - self.anchor_year.unwrap_or(y)).rem_euclid(self.interval_years.unwrap_or(1)) == 0
            && !self.excluded_years.contains(&y)
            && !self
                .excluded_year_cycles
                .iter()
                .any(|c| y.rem_euclid(c.modulus_years) == c.remainder.rem_euclid(c.modulus_years))
    }
    // Only the hourly cadence can fall before the ordinary two-hour check.
    fn segment(&self, now: i64) -> Option<i64> {
        if let Some(w) = &self.confirmed {
            let lead = w.start - 72 * 3600;
            if (lead..=w.end).contains(&now) {
                return (self.active_hours.unwrap_or(1) == 1).then_some(lead);
            }
        }
        let zone = self.zone.parse::<Tz>().ok()?;
        let mut month = DateTime::from_timestamp(now, 0)?
            .with_timezone(&zone)
            .date_naive()
            .with_day(1)?;
        if self.cadence_hours.unwrap_or(168) != 1 || !self.eligible(month) {
            return None;
        }
        for _ in 0..11 {
            let previous = month.checked_sub_months(Months::new(1))?;
            if !self.eligible(previous) {
                break;
            }
            month = previous;
        }
        zone.from_local_datetime(&month.and_hms_opt(0, 0, 0)?)
            .earliest()
            .map(|t| t.timestamp())
    }
}

type Plans<'a> = HashMap<(&'a str, &'a str), HashMap<&'a str, i64>>;
pub(super) fn active(editorial: Option<&Editorial>, now: i64) -> Plans<'_> {
    let mut plans = Plans::new();
    if let Some(ed) = editorial {
        for t in ed.targets.values() {
            if let Some(plan) = &t.discovery
                && !ed.library.items.get(&t.id).is_some_and(|p| p.blocked)
                && let Some(start) = plan.segment(now)
            {
                for station in &plan.stations {
                    plans
                        .entry((&plan.namespace, station))
                        .or_default()
                        .insert(&t.id, start);
                }
            }
        }
    }
    plans
}
pub(super) fn needs_check(
    db: &Connection,
    channel: &Channel,
    key: &StationKey,
    namespace: &str,
    ed: &Editorial,
    plans: &Plans,
    now: i64,
) -> Result<bool, &'static str> {
    let Some(targets) = plans.get(&(namespace, &key.station)) else {
        return Ok(false);
    };
    let schedule = |id: &str| ed.library.items.get(id).and_then(|p| p.schedule.as_ref());
    let mut pending = targets.clone();
    pending.retain(|id, _| schedule(id).is_none_or(|s| s.includes(&channel.id)));
    let Some(&since) = pending.values().min() else {
        return Ok(false);
    };
    let mut past=db.prepare_cached("SELECT target,start,stop FROM observations WHERE feed=?1 AND station=?2 AND slot=?3 AND anchor=?4 AND start>=?5 AND stop<=?6").map_err(database_error)?;
    for origin in channel
        .programme_origins
        .iter()
        .filter(|o| channel.has_live_line(o.slot))
    {
        let mut rows = past
            .query(params![
                key.feed,
                key.station,
                origin.slot,
                origin.anchor,
                since,
                now
            ])
            .map_err(database_error)?;
        while let Some(r) = rows.next().map_err(database_error)? {
            let id: String = r.get(0).map_err(database_error)?;
            let start = r.get(1).map_err(database_error)?;
            let stop = r.get(2).map_err(database_error)?;
            if pending.get(id.as_str()).is_some_and(|&s| start >= s)
                && schedule(&id).is_none_or(|s| s.accepts(&channel.id, start, stop))
            {
                pending.remove(id.as_str());
            }
        }
    }
    if pending.is_empty() {
        return Ok(false);
    }
    let mut stmt=db.prepare_cached("SELECT start,stop,title,subtitle,description FROM airings WHERE feed=?1 AND station=?2 AND start>=?3 AND stop<=?4 ORDER BY start DESC LIMIT 4096").map_err(database_error)?;
    let mut rows = stmt
        .query(params![key.feed, key.station, since, now])
        .map_err(database_error)?;
    let mut batch = ed.batch();
    while let Some(r) = rows.next().map_err(database_error)? {
        let start = r.get(0).map_err(database_error)?;
        let stop = r.get(1).map_err(database_error)?;
        let airing = super::match_row(&mut batch, r, 2)?;
        for origin in channel
            .programme_origins
            .iter()
            .filter(|o| channel.has_live_line(o.slot))
        {
            let subject = Subject {
                slot: origin.slot,
                anchor: origin.anchor.clone(),
                title: airing.key().to_owned(),
            };
            if let Some(id) = airing.target_id(&subject, origin.folded_name()) {
                if pending.get(id).is_some_and(|&s| start >= s)
                    && schedule(id).is_none_or(|s| s.accepts(&channel.id, start, stop))
                {
                    pending.remove(id);
                    if pending.is_empty() {
                        return Ok(false);
                    }
                }
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn at(date: &str) -> i64 {
        DateTime::parse_from_rfc3339(date).unwrap().timestamp()
    }
    #[test]
    fn calendar_respects_local_months_gaps_and_year_cycles() {
        let mut p:DiscoveryPlan=serde_json::from_value(json!({"namespace":"tv","stations":["a"],"zone":"Asia/Shanghai",
            "months":[12,1,3],"cadenceHours":1,"excludedYears":[2028],"excludedYearCycles":[{"modulusYears":4,"remainder":-3}]})).unwrap();
        assert!(p.valid());
        let start = at("2026-11-30T16:00:00Z");
        assert_eq!(p.segment(start - 1), None);
        assert_eq!(p.segment(at("2027-01-15T00:00:00Z")), Some(start));
        assert_eq!(
            p.segment(at("2027-03-01T00:00:00Z")),
            Some(at("2027-02-28T16:00:00Z"))
        );
        for y in [2028, 2029] {
            assert_eq!(p.segment(at(&format!("{y}-03-01T00:00:00Z"))), None);
        }
        p.interval_years = Some(2);
        assert!(!p.valid());
        p.anchor_year = Some(2026);
        assert!(p.valid());
        assert_eq!(p.segment(start), Some(start));
        assert_eq!(p.segment(at("2027-01-01T00:00:00Z")), None);
        let lead = at("2027-02-01T00:00:00Z");
        p.confirmed = Some(Window {
            start: lead + 72 * 3600,
            end: lead + 96 * 3600,
        });
        assert_eq!(p.segment(lead - 1), None);
        assert_eq!(p.segment(lead), Some(lead));
        assert_eq!(p.segment(lead + 96 * 3600), Some(lead));
        assert_eq!(p.segment(lead + 96 * 3600 + 1), None);
        assert_eq!(p.segment(start), Some(start));
    }
}
