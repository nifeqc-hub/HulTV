// A bounded, versioned schedule, independent of the one selectable guide page.
// A closed page's token is never resurrected. No playback URLs or persistent cache.
use super::*;
use guide_policy::{HORIZON, SPAN};
use programmes::Programme;

const HOUR: i64 = 3600;
const MAX_ROWS: usize = 2048;
const MAX_CHOICES: usize = 8192;
const MAX_TEXT: usize = 4 * 1024 * 1024;

struct Block {
    from: i64,
    until: i64,
    items: Vec<Programme>,
}

pub(super) struct Schedule {
    versions: (u64, u64, u64),
    origin: i64,
    blocks: Vec<Block>,
    hints: fixtures::Hints,
}

// Relative hour bits reject unrelated days cheaply. Half-open timestamps below
// still decide exact membership, including late starts and overnight broadcasts.
fn mask(origin: i64, start: i64, end: i64) -> u128 {
    if end <= origin || end <= start {
        return 0;
    }
    let first = start.saturating_sub(origin).max(0) / HOUR;
    let last = (end.saturating_sub(origin) - 1) / HOUR;
    if first >= 72 {
        return 0;
    }
    ((1u128 << (last.min(71) + 1)) - 1) & (u128::MAX << first)
}

impl Schedule {
    fn fits(&self) -> bool {
        let mut rows = 0;
        let mut choices = 0;
        let mut bytes = 0;
        for p in self.blocks.iter().flat_map(|block| &block.items) {
            rows += 1;
            choices += p.channels.len();
            bytes += p.title.len() + p.subtitle.len() + p.description.len() + p.search_tags.len();
        }
        rows <= MAX_ROWS && choices <= MAX_CHOICES && bytes <= MAX_TEXT
    }

    fn slice(&self, reference: i64, from: i64, until: i64) -> Vec<Programme> {
        let hours = mask(reference, from, until);
        let mut seen: std::collections::HashMap<(&str, Option<&str>), usize> =
            std::collections::HashMap::new();
        let mut out: Vec<Programme> = Vec::new();
        for p in self
            .blocks
            .iter()
            .filter(|b| {
                mask(reference, b.from, b.until) & hours != 0 && b.from < until && b.until > from
            })
            .flat_map(|b| &b.items)
        {
            if p.start >= until || (p.start < from && !p.stop.is_some_and(|s| s > from)) {
                continue;
            }
            let mut item = p.clone();
            item.channels.retain(|c| {
                c.start < until && (c.start >= from || c.stop.is_some_and(|s| s > from))
            });
            if item.channels.is_empty() {
                continue;
            }
            // Adjacent blocks both include a broadcast spanning their boundary.
            // Row IDs survive projection, while the suffix is local to its block.
            let row = p.id.split_once(':').map_or(p.id.as_str(), |(row, _)| row);
            let target = p.recognition.as_ref().map(|hit| hit.target.id.as_str());
            if let Some(&idx) = seen.get(&(row, target)) {
                let existing = &mut out[idx];
                for ch in item.channels {
                    if !existing.channels.iter().any(|c| {
                        c.id == ch.id && c.source_slot == ch.source_slot && c.start == ch.start
                    }) {
                        existing.channels.push(ch);
                    }
                }
                existing.start = existing.start.min(item.start);
                existing.stop = match (existing.stop, item.stop) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                existing.refresh_live(reference);
            } else {
                item.refresh_live(reference);
                seen.insert((row, target), out.len());
                out.push(item);
            }
        }
        out
    }
}

impl Core {
    // Cold access and background preparation share this path. The runtime serializes
    // business requests, so opening during preparation joins the completed work.
    pub(super) fn ensure_curated(
        &mut self,
        now: i64,
        from: i64,
        until: i64,
        prepare: bool,
    ) -> Result<(bool, bool), &'static str> {
        self.open_guide()?;
        self.open_editorial()?;
        let versions = self.programme_versions()?;
        let horizon = now.checked_add(HORIZON).ok_or("invalidWindow")?;
        let mut schedule = self
            .curated_schedule
            .take()
            .filter(|s| s.versions == versions && s.origin <= now)
            .unwrap_or_else(|| Schedule {
                versions,
                origin: now,
                blocks: Vec::new(),
                hints: fixtures::Hints::new(&self.channels),
            });
        schedule.blocks.retain(|b| b.until > now);
        schedule.origin = now;
        // Source priority and simulcast equivalence depend on the interval. Keep
        // each six-hour window intact, including its own crossing airings. Prepare
        // the next window once to absorb clock drift without shifting later pages.
        let end = if prepare && schedule.blocks.is_empty() {
            until.saturating_add(SPAN).min(horizon)
        } else {
            until
        };
        let mut cursor = from;
        let mut reused = true;
        let guide = self.guide.as_ref().unwrap();
        let editorial = self.editorial.as_ref().unwrap();
        while cursor < end {
            let pos = schedule.blocks.partition_point(|b| b.until <= cursor);
            let next = schedule.blocks.get(pos);
            if let Some(b) = next
                && b.from <= cursor
            {
                cursor = b.until;
                continue;
            }
            let stop = cursor
                .saturating_add(SPAN)
                .min(horizon)
                .min(next.map_or(horizon, |b| b.from));
            if stop <= cursor {
                return Err("invalidWindow");
            }
            let (window, pairs) =
                guide.curated_window(&self.channels, cursor, stop, editorial)?;
            if window.version != versions.0
                || window.refill_at.is_some()
                || window.airings.len() > MAX_ROWS
                || pairs.selected.len() > MAX_CHOICES
            {
                return Ok((false, false));
            }
            let (mut items, _) =
                programmes::project_schedule(window, editorial, None, now, &[], Some(&pairs));
            schedule.hints.apply(&mut items, now);
            schedule.blocks.insert(
                pos,
                Block {
                    from: cursor,
                    until: stop,
                    items,
                },
            );
            if schedule.blocks.len() > 26 || !schedule.fits() {
                return Ok((false, false));
            }
            reused = false;
            cursor = stop;
        }
        if !reused && self.programme_versions()? != versions {
            return Ok((false, false));
        }
        self.curated_schedule = Some(schedule);
        Ok((true, reused))
    }

    pub(super) fn quick_programmes(
        &mut self,
        reference: i64,
        index: i64,
        filter: discovery::Filter,
        current: Option<String>,
    ) -> Result<Value, &'static str> {
        if self.catalog.programme_rules_state()? != "ready" {
            return Err("programmeRulesUnavailable");
        }
        if filter.personal_picks && filter.progressive_schedule {
            let step = if filter.previous_schedule_window { -1 } else { 1 };
            let mut window = index;
            // Keep the visible page when paging reaches the end without a match.
            let previous = ((index > 0 || step < 0)
                && self.guide_page.as_ref().is_some_and(|page| {
                    page.curated
                        && page.bounds.0 >= reference
                        && page.bounds.1 - page.bounds.0 == SPAN
                        && page.catalog_version == self.catalog_version
                        && page.matching_version == self.matching_version
                        && page.programme_version == self.programme_version
                }))
            .then(|| self.guide_page.take())
            .flatten();
            loop {
                let (from, until) = guide_policy::bounds(reference, window)?;
                let mut reply = self.curated_programme_page(
                    reference, from, until, filter.clone(), current.clone(), false,
                )?;
                let page = &reply["guide_page"];
                let following = window + step;
                if page["total"].as_u64() != Some(0)
                    || page["truncated"].as_bool() == Some(true)
                {
                    reply["guide_page"]["schedule_window"] = json!(window);
                    return Ok(reply);
                }
                if !(0..guide_policy::WINDOWS).contains(&following) {
                    if let Some(previous) = previous
                        && self.guide_page.as_ref().is_some_and(|p| p.guide_version == previous.guide_version)
                    {
                        let mut reply = previous.response(0)?;
                        if step > 0
                            && let (Some(total), Some(size)) = (
                                reply["guide_page"]["total"].as_u64(),
                                reply["guide_page"]["size"].as_u64(),
                            )
                            && total > size
                            && size > 0
                        {
                            reply = previous.response(((total - 1) / size * size) as usize)?;
                        }
                        reply["guide_page"]["schedule_window"] =
                            json!((previous.bounds.0 - reference) / SPAN);
                        self.guide_page = Some(previous);
                        return Ok(reply);
                    }
                    reply["guide_page"]["schedule_window"] = json!(window);
                    return Ok(reply);
                }
                window = following;
            }
        }
        let (from, mut until) = guide_policy::bounds(reference, index)?;
        let selection_horizon = filter.personal_picks && index == 0;
        if selection_horizon {
            until = reference.checked_add(HORIZON).ok_or("invalidWindow")?;
        }
        self.curated_programme_page(reference, from, until, filter, current, selection_horizon)
    }

    fn curated_programme_page(
        &mut self,
        reference: i64,
        from: i64,
        until: i64,
        filter: discovery::Filter,
        current: Option<String>,
        selection_horizon: bool,
    ) -> Result<Value, &'static str> {
        if !fixtures::names(&filter.fixture_terms).is_empty() {
            if selection_horizon {
                self.open_guide()?;
                self.open_editorial()?;
                return self.project_selection_horizon(reference, until, filter, current.as_deref());
            }
            return self.guide_window(Some(reference), from, until, filter, current);
        }
        let (ready, reused) = self.ensure_curated(reference, from, until, false)?;
        if !ready {
            if selection_horizon {
                return self.project_selection_horizon(reference, until, filter, current.as_deref());
            }
            return self.guide_window(Some(reference), from, until, filter, current);
        }
        let schedule = self.curated_schedule.as_ref().unwrap();
        let programmes = schedule.slice(reference, from, until);
        let guide_version = schedule.versions.0;
        let projection = crate::programme_actions::ProjectedProgrammes {
            last_start: None,
            bounds: (from, until),
            guide_version,
            refill_at: None,
            items: programmes,
        };
        let mut response =
            self.publish_programmes(projection, reference, filter, current.as_deref())?;
        response["curated_reused"] = json!(reused);
        Ok(response)
    }

    fn project_selection_horizon(
        &mut self,
        from: i64,
        until: i64,
        filter: discovery::Filter,
        current: Option<&str>,
    ) -> Result<Value, &'static str> {
        let guide = self.guide.as_ref().unwrap();
        let editorial = self.editorial.as_ref().unwrap();
        let versions = self.programme_versions()?;
        let mut schedule = Schedule {
            versions,
            origin: from,
            blocks: Vec::new(),
            hints: fixtures::Hints::new(&self.channels),
        };
        let terms = fixtures::names(&filter.fixture_terms);
        let mut refill_at = None;
        let mut start = from;
        while start < until {
            let end = start.saturating_add(SPAN).min(until);
            let (window, pairs) =
                guide.collect_window(&self.channels, start, end, editorial, &terms)?;
            if window.version != versions.0 {
                return Err("staleProgramme");
            }
            if let Some(time) = window.refill_at {
                refill_at = Some(refill_at.map_or(time, |previous: i64| previous.min(time)));
            }
            let (mut items, _) =
                programmes::project_schedule(window, editorial, None, from, &[], Some(&pairs));
            if !terms.is_empty() {
                schedule.hints.apply(&mut items, from);
            }
            items.retain(|item| item.recognition.is_some() || fixtures::selected(item, &terms));
            schedule.blocks.push(Block {
                from: start,
                until: end,
                items,
            });
            if !schedule.fits() {
                schedule.blocks.pop();
                refill_at = Some(refill_at.map_or(start, |previous| previous.min(start)));
                break;
            }
            start = end;
        }
        self.publish_programmes(
            crate::programme_actions::ProjectedProgrammes {
                bounds: (from, until),
                guide_version: versions.0,
                refill_at,
                last_start: None,
                items: schedule.slice(from, from, until),
            },
            from,
            filter,
            current,
        )
    }
}
