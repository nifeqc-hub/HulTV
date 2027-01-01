use crate::{GuidePage, lookup, programmes::Programme};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

const SIZE: usize = 50;

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct Filter {
    pub text: String,
    pub language: String,
    pub compact: bool,
    pub scope: Scope,
    pub category: Option<String>,
    #[serde(rename = "categoryRoot")]
    pub category_root: Option<String>,
    pub featured: bool,
    pub followed: bool,
    // Right-key schedule: visible rule matches and selected sports fixtures.
    // Explicit follow-only requests use `followed`.
    #[serde(rename = "personalPicks")]
    pub personal_picks: bool,
    #[serde(rename = "progressiveSchedule")]
    pub progressive_schedule: bool,
    #[serde(rename = "previousScheduleWindow")]
    pub previous_schedule_window: bool,
    pub recognized: bool,
    pub curated: bool,
    #[serde(rename = "fixtureTerms")]
    pub fixture_terms: String,
    pub group: Option<String>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Scope {
    #[default]
    All,
    Live,
    Upcoming,
}

impl Filter {
    pub fn explicit(&self) -> bool {
        !self.text.trim().is_empty() || self.followed || self.featured || self.group.is_some()
    }
}

pub(super) struct Discovery {
    explicit: bool,
    language: String,
    reference: i64,
    refill_at: Option<i64>,
    current: Option<usize>,
    active_channel: Option<String>,
    categories: BTreeSet<Arc<str>>,
    branches: BTreeMap<String, Vec<Arc<str>>>,
    next_change: Option<i64>,
    search: Option<lookup::Index>,
    matches: Vec<usize>,
    page_size: usize,
}

fn searchable(item: &Programme) -> String {
    let mut fields = format!("{}\0{}", item.title, item.subtitle);
    if let Some(rule) = &item.recognition {
        fields.push_str(&format!("\0{}\0{}", rule.target.name, rule.target.category));
    }
    fields.push('\0');
    fields.push_str(&item.search_tags);
    for channel in &item.channels {
        fields.push('\0');
        fields.push_str(&channel.name);
        if let Some(region) = &channel.region {
            fields.push('\0');
            fields.push_str(region);
        }
    }
    fields
}

fn category_root(category: &str) -> &str {
    category
        .split_once(" → ")
        .map_or(category, |(root, _)| root)
}

impl Discovery {
    pub fn new(
        items: &[Programme],
        reference: i64,
        refill_at: Option<i64>,
        channel: Option<&str>,
        filter: Filter,
    ) -> Self {
        let categories: BTreeSet<_> = items
            .iter()
            .filter_map(|item| item.recognition.as_ref().map(|r| r.target.category.clone()))
            .collect();
        let mut branches = BTreeMap::<String, Vec<Arc<str>>>::new();
        for category in &categories {
            branches
                .entry(category_root(category).to_owned())
                .or_default()
                .push(category.clone());
        }
        let mut result = Self {
            explicit: false,
            language: String::new(),
            branches,
            next_change: None,
            reference,
            refill_at,
            current: None,
            active_channel: None,
            categories,
            search: None,
            matches: Vec::new(),
            page_size: SIZE,
        };
        result.update_clock(items, reference, channel);
        result.filter(items, filter);
        result
    }

    fn update_clock(&mut self, items: &[Programme], reference: i64, channel: Option<&str>) {
        self.reference = reference;
        self.active_channel = channel.map(str::to_owned);
        self.current = channel.and_then(|id| {
            items.iter().position(|item| {
                item.channels
                    .iter()
                    .any(|choice| choice.id == id && choice.live)
            })
        });
        // Frozen pages keep a common reference. Clients can request a new page at this boundary.
        self.next_change = items
            .iter()
            .flat_map(|item| &item.channels)
            .flat_map(|c| [Some(c.start), c.stop])
            .flatten()
            .chain(self.refill_at)
            .filter(|t| *t > reference)
            .min();
    }

    pub fn drop_search_cache(&mut self) {
        self.search = None;
    }

    pub fn filter(&mut self, items: &[Programme], filter: Filter) {
        self.explicit = filter.explicit();
        self.language = filter.language;
        self.page_size = if filter.compact { 10 } else { SIZE };
        let searching = !filter.text.trim().is_empty();
        let candidates = searching.then(|| {
            self.search
                .get_or_insert_with(|| lookup::Index::new(items.iter().map(searchable)))
                .matches(&filter.text, false)
        });
        let terms = crate::fixtures::names(&filter.fixture_terms);
        self.matches.clear();
        for row in 0..candidates.as_ref().map_or(items.len(), Vec::len) {
            let index = candidates.as_ref().map_or(row, |ids| ids[row]);
            let item = &items[index];
            let visible = match filter.scope {
                Scope::All => {
                    item.start > self.reference || item.stop.is_some_and(|end| end > self.reference)
                }
                Scope::Live => item.live,
                Scope::Upcoming => item.start > self.reference,
            };
            let rule = item.recognition.as_ref();
            let fixture_selected = !terms.is_empty() && crate::fixtures::selected(item, &terms);
            if !visible
                || (filter.personal_picks && !fixture_selected && rule.is_none())
                || (!filter.personal_picks && !terms.is_empty() && !fixture_selected)
                || (filter.recognized && rule.is_none())
                || (filter.followed && !rule.is_some_and(|r| r.followed))
                || filter
                    .group
                    .as_ref()
                    .is_some_and(|name| rule.is_none_or(|r| !r.groups.contains(name)))
                || (filter.featured && !rule.is_some_and(|r| r.featured))
                || filter.category_root.as_ref().is_some_and(|root| {
                    rule.is_none_or(|r| {
                        let category = &r.target.category;
                        category_root(category) != root
                    })
                })
                || filter
                    .category
                    .as_ref()
                    .is_some_and(|c| rule.is_none_or(|r| r.target.category.as_ref() != c))
            {
                continue;
            }
            self.matches.push(index);
        }
        if searching {
            return;
        }
        if filter.curated {
            // Keep the current-channel marker without moving its airing ahead of earlier starts.
            self.matches
                .sort_by_key(|&i| (!items[i].live, items[i].start));
        } else if let Some(position) = self.matches.iter().position(|&i| Some(i) == self.current) {
            self.matches[..=position].rotate_right(1);
        }
    }
}

#[derive(Deserialize)]
pub(super) struct AiringLocation {
    channel: String,
    source: u32,
    title: String,
    subtitle: Option<String>,
    start: i64,
    stop: Option<i64>,
}

impl GuidePage {
    pub(super) fn airing(&self, id: &str) -> Result<&Programme, &'static str> {
        self.programmes
            .iter()
            .find(|item| item.id == id)
            .ok_or("staleProgramme")
    }

    pub(super) fn failed_sources_for<'a>(
        &self,
        items: impl Iterator<Item = &'a Programme>,
    ) -> HashSet<(&str, u32)> {
        let mut unavailable = HashSet::new();
        if self.failed_lines.is_empty() {
            return unavailable;
        }
        let ids: HashSet<_> = items
            .flat_map(|item| &item.channels)
            .map(|choice| choice.id.as_str())
            .collect();
        let mut slots = HashMap::new();
        for channel in self
            .route_catalog
            .iter()
            .filter(|channel| ids.contains(channel.id.as_str()))
        {
            slots.clear();
            for line in &channel.lines {
                let failed = self.failed_lines.contains(line);
                slots
                    .entry(line.source_slot)
                    .and_modify(|all_failed| *all_failed &= failed)
                    .or_insert(failed);
            }
            unavailable.extend(slots.iter().filter_map(|(&slot, &all_failed)| {
                all_failed.then_some((channel.id.as_str(), slot))
            }));
        }
        unavailable
    }

    pub(super) fn display_choices<'a>(
        &self,
        item: &'a Programme,
        failed: &HashSet<(&str, u32)>,
    ) -> Vec<&'a crate::programmes::Choice> {
        let mut choices: Vec<_> = item.channels.iter().collect();
        if self.curated && choices.len() > 1 {
            let rank = |choice: &crate::programmes::Choice| {
                (
                    !choice.live,
                    failed.contains(&(choice.id.as_str(), choice.source_slot)),
                    self.discovery.active_channel.as_deref() != Some(choice.id.as_str()),
                    self.favourite_channels
                        .get(choice.id.as_str())
                        .copied()
                        .unwrap_or(usize::MAX),
                    choice.directory_position,
                )
            };
            choices.sort_unstable_by(|left, right| {
                rank(left)
                    .cmp(&rank(right))
                    .then_with(|| left.id.cmp(&right.id))
                    .then_with(|| left.source_slot.cmp(&right.source_slot))
                    .then_with(|| left.start.cmp(&right.start))
            });
            let mut seen = std::collections::HashSet::new();
            choices.retain(|&choice| seen.insert(choice.id.as_str()));
        }
        choices
    }

    // Move the six-hour search interval only if no visible record changes
    // at its leading edge. The caller also checks the newly exposed tail.
    pub(super) fn can_slide_search(&self, from: i64, until: i64) -> bool {
        let view = &self.discovery;
        self.bounds.0 == view.reference
            && from > view.reference
            && from < self.bounds.1
            && self.bounds.1 - self.bounds.0 == crate::guide_policy::SPAN
            && until.checked_sub(from) == Some(crate::guide_policy::SPAN)
            && view.refill_at.is_none()
            && view.next_change.is_none_or(|t| from < t)
    }

    pub(super) fn refresh(&mut self, reference: i64, channel: Option<&str>, filter: Filter) {
        let view = &mut self.discovery;
        // Rewind is possible after a clock correction. Forward movement inside
        // the same interval between boundaries cannot change any live flags.
        if reference < view.reference || view.next_change.is_some_and(|t| reference >= t) {
            for item in &mut self.programmes {
                item.refresh_live(reference);
            }
        }
        view.update_clock(&self.programmes, reference, channel);
        view.filter(&self.programmes, filter);
    }

    pub(super) fn needs_new_window(&self, now: i64) -> bool {
        (now < self.bounds.0 && self.discovery.reference >= self.bounds.0)
            || self.discovery.refill_at.is_some_and(|t| now >= t)
    }

    fn first_page(&self) -> impl Iterator<Item = &Programme> {
        self.discovery
            .matches
            .iter()
            .take(self.discovery.page_size)
            .map(|&i| &self.programmes[i])
    }

    pub(super) fn focus_anchor(&self, id: &str) -> Option<(usize, AiringLocation)> {
        let (position, item) = self
            .first_page()
            .enumerate()
            .find(|(_, item)| item.id == id)?;
        let c = item.channels.first()?;
        Some((
            position,
            AiringLocation {
                title: item.title.clone(),
                subtitle: Some(item.subtitle.clone()),
                channel: c.id.clone(),
                source: c.source_slot,
                start: c.start,
                stop: c.stop,
            },
        ))
    }

    pub(super) fn first_page_focus(
        &self,
        position: usize,
        anchor: AiringLocation,
    ) -> (Option<&str>, bool) {
        // A row ID is local to a projection. Never reuse it across a window replacement.
        let mut matches = self
            .first_page()
            .filter(|item| Self::contains(item, &anchor));
        if let Some(item) = matches.next()
            && matches.next().is_none()
        {
            return (Some(item.id.as_str()), true);
        }
        (
            self.first_page()
                .take(position + 1)
                .last()
                .map(|item| item.id.as_str()),
            false,
        )
    }

    fn contains(item: &Programme, anchor: &AiringLocation) -> bool {
        item.title == anchor.title
            && anchor
                .subtitle
                .as_deref()
                .is_none_or(|subtitle| subtitle == item.subtitle.as_str())
            && item.channels.iter().any(|c| {
                c.id == anchor.channel
                    && c.source_slot == anchor.source
                    && c.start == anchor.start
                    && c.stop == anchor.stop
            })
    }

    pub(super) fn locate(&self, anchor: AiringLocation) -> Result<Value, &'static str> {
        let mut found = self
            .discovery
            .matches
            .iter()
            .enumerate()
            .filter(|(_, i)| Self::contains(&self.programmes[**i], &anchor));
        let (index, &item) = found.next().ok_or("staleProgramme")?;
        if found.next().is_some() {
            return Err("staleProgramme");
        }
        let size = self.discovery.page_size;
        let mut response = self.response(index / size * size)?;
        response["guide_page"]["restored"] = json!(self.programmes[item].id);
        Ok(response)
    }

    pub(super) fn response(&self, offset: usize) -> Result<Value, &'static str> {
        let view = &self.discovery;
        let total = view.matches.len();
        if offset != 0 && (offset >= total || !offset.is_multiple_of(view.page_size)) {
            return Err("staleProgramme");
        }
        let visible = view.matches[offset..].iter().take(view.page_size);
        let failed = self.failed_sources_for(visible.clone().map(|&i| &self.programmes[i]));
        let items: Vec<_> = visible
            .map(|&i| {
                let choices = self.display_choices(&self.programmes[i], &failed);
                let can_play_default = self.curated
                    && choices.first().is_some_and(|choice| {
                        choice.live && !failed.contains(&(choice.id.as_str(), choice.source_slot))
                    });
                crate::programme_resources::Card::for_item(
                    &self.programmes[i],
                    &view.language,
                    self.curated,
                    choices,
                    can_play_default,
                )
            })
            .collect();
        Ok(json!({"guide_page":{
            "window_count":if self.bounds.1.saturating_sub(self.bounds.0) == crate::guide_policy::HORIZON && self.curated {
                1
            } else if view.explicit {
                crate::guide_policy::available(view.reference,self.last_start)
            } else {
                crate::guide_policy::WINDOWS
            },"from":self.bounds.0,"until":self.bounds.1,
            "wake_at":(offset == 0).then(|| view.next_change.unwrap_or(self.bounds.1).min(self.bounds.1)),
            "token":self.token, "programmes":items, "truncated":view.refill_at.is_some(), "categories":view.categories,
            "branches":view.branches,"next_change":view.next_change,"reference":view.reference, "total":total, "offset":offset, "size":view.page_size,
            "current":view.current.map(|i| &self.programmes[i].id)
        }}))
    }
}
