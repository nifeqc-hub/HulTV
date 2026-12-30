use crate::{
    guide::Window,
    programme_preferences::{Editorial, Recognition, Recognitions, Subject},
    programme_rules::folded_title_key,
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Clone, Serialize)]
pub(crate) struct Programme {
    pub live: bool,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub description: Arc<str>,
    #[serde(skip)]
    pub search_tags: Arc<str>,
    pub start: i64,
    pub stop: Option<i64>,
    #[serde(skip)]
    pub channels: Vec<Choice>,
    pub recognition: Option<Arc<Recognition>>,
}

pub(crate) const CHOICE_PAGE: usize = 32;

impl Programme {
    pub(super) fn choices_for<'a>(
        &'a self,
        channel: &'a str,
        source: Option<u32>,
    ) -> impl Iterator<Item = &'a Choice> {
        self.channels.iter().filter(move |choice| {
            choice.id == channel && source.is_none_or(|slot| slot == choice.source_slot)
        })
    }

    pub(super) fn refresh_live(&mut self, reference: i64) {
        self.live = false;
        for choice in &mut self.channels {
            choice.live = live_at(choice.start, choice.stop, reference);
            self.live |= choice.live;
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Route {
    pub id: String,
    pub name: String,
    pub source_slot: u32,
    pub source_name: String,
    #[serde(skip)]
    pub directory_position: u32,
    #[serde(skip)]
    pub anchor: String,
    #[serde(skip)]
    pub region: Option<String>,
}

#[derive(Clone, Serialize)]
pub(crate) struct Choice {
    pub live: bool,
    pub start: i64,
    pub stop: Option<i64>,
    #[serde(flatten, serialize_with = "serialize_route")]
    route: Arc<Route>,
    #[serde(skip)]
    title_key: Arc<str>,
    #[serde(skip)]
    pub recognition: Option<Arc<Recognition>>,
}

fn serialize_route<S: serde::Serializer>(value: &Route, serializer: S) -> Result<S::Ok, S::Error> {
    value.serialize(serializer)
}

impl std::ops::Deref for Choice {
    type Target = Route;
    fn deref(&self) -> &Route {
        &self.route
    }
}

impl Choice {
    pub fn subject(&self) -> Subject {
        Subject {
            slot: self.source_slot,
            anchor: self.anchor.clone(),
            title: self.title_key.to_string(),
        }
    }
}

#[derive(Clone, Hash, PartialEq, Eq)]
enum Identity {
    Known {
        system: String,
        feed: Option<u32>,
        event: String,
        title: String,
        start: i64,
    },
    RuleEvent {
        bucket: i64,
        key: String,
    },
    Episode {
        title: String,
        subtitle: String,
        start: i64,
        stop: i64,
    },
    Airing(u64),
}

fn episode_identity(title: &str, subtitle: &str, start: i64, stop: i64) -> Option<Identity> {
    // A short episode title can be specific. A generic broadcast label cannot
    // establish that two independent schedules refer to the same episode.
    let subtitle = subtitle.trim();
    let generic = crate::fixtures::is_generic_episode_subtitle(subtitle);
    if generic
        || subtitle == title
        || subtitle
            .chars()
            .filter(|c| c.is_alphanumeric())
            .take(2)
            .count()
            < 2
    {
        return None;
    }
    Some(Identity::Episode {
        title: title.to_owned(),
        subtitle: subtitle.to_owned(),
        start,
        stop,
    })
}

#[cfg(test)]
#[test]
fn episode_identity_needs_specific_copy_and_the_same_slot() {
    assert!(episode_identity("纪录片", "长江", 200, 260).is_some());
    assert!(episode_identity("纪录片", "重播", 200, 260).is_none());
    assert!(episode_identity("Series", "live broadcast", 200, 260).is_none());
    assert!(
        episode_identity("纪录片", "长江", 200, 260)
            != episode_identity("纪录片", "黄河", 200, 260)
    );
    assert!(
        episode_identity("纪录片", "长江", 200, 260)
            != episode_identity("纪录片", "长江", 201, 261)
    );
}

// Share byte-identical EPG copy only. Never fold descriptions or reuse
// editorial text as guide evidence. The index lives only during projection.
fn shared_description(
    pool: &mut HashSet<Arc<str>>,
    previous: Option<&Programme>,
    text: &str,
) -> Arc<str> {
    // Adjacent listings often carry identical station boilerplate.
    if let Some(last) = previous
        && last.description.as_ref() == text
    {
        return Arc::clone(&last.description);
    }
    if let Some(existing) = pool.get(text) {
        return Arc::clone(existing);
    }
    let result: Arc<str> = text.into();
    if pool.len() < 256 {
        pool.insert(Arc::clone(&result));
    }
    result
}

pub(crate) fn live_at(start: i64, stop: Option<i64>, wall: i64) -> bool {
    start <= wall && stop.is_some_and(|end| wall < end)
}

pub(crate) fn project(
    window: Window<'_>,
    editorial: &Editorial,
    restrict: Option<(&str, u32)>,
    reference: i64,
) -> (Vec<Programme>, bool) {
    project_with_previous(window, editorial, restrict, reference, &[])
}

// Keep a frozen page unchanged until a fresh request is issued. Neither
// following nor grouping affects matching, merging, search text or eligibility.
pub(crate) fn refresh_preferences(items: &mut [Programme], editorial: &Editorial) {
    let mut hits = Recognitions::new(editorial);
    let mut refresh = |slot: &mut Option<Arc<Recognition>>| {
        let Some(old) = slot else {
            return;
        };
        let pref = editorial.library.items.get(&old.target.id);
        if old.followed != pref.is_some_and(|p| p.followed)
            || pref.map_or(!old.groups.is_empty(), |p| p.groups != old.groups)
        {
            if let Some(target) = editorial.targets.get(&old.target.id) {
                *old = hits.for_airing(target, old.manual, &old.target.name);
            }
        }
    };
    for item in items {
        refresh(&mut item.recognition);
        for choice in &mut item.channels {
            refresh(&mut choice.recognition);
        }
    }
}

pub(crate) fn project_with_previous(
    window: Window<'_>,
    editorial: &Editorial,
    restrict: Option<(&str, u32)>,
    reference: i64,
    previous: &[Programme],
) -> (Vec<Programme>, bool) {
    project_schedule(window, editorial, restrict, reference, previous, None)
}

pub(crate) fn project_schedule(
    window: Window<'_>,
    editorial: &Editorial,
    restrict: Option<(&str, u32)>,
    reference: i64,
    previous: &[Programme],
    selected: Option<&crate::guide::Eligible>,
) -> (Vec<Programme>, bool) {
    // Borrow from the one active page. Never use row IDs, prior timing, or
    // hidden/merged descriptions as proof that a new airing is unchanged.
    let mut prior = HashMap::new();
    if editorial.title_only() {
        for item in previous {
            match &item.recognition {
                Some(hit) if hit.manual || crate::builtin::is_programme(&hit.target.id) => continue,
                Some(hit) => {
                    if let Some(target) = editorial.targets.get(&hit.target.id) {
                        prior.insert(item.title.as_str(), Some(target));
                    }
                }
                None => {
                    prior.insert(item.title.as_str(), None);
                }
            }
        }
    }
    let mut indices = HashMap::new();
    let mut routes = HashMap::new();
    let mut seen = HashSet::new();
    let mut programmes: Vec<Programme> = Vec::new();
    let mut batch = editorial.batch();
    let mut recognitions = Recognitions::new(editorial);
    let mut descriptions = HashSet::new();
    for row in window.airings {
        let airing = batch.prepare(&row.title, &row.subtitle, &row.description);
        if let Some(&hit) = prior.get(row.title.as_str()) {
            airing.reuse_automatic(hit);
        }
        let folded_title = airing.evidence.title;
        let title = airing.key();
        let mut title_key: Option<Arc<str>> = None;
        let identity = match (row.system, row.event) {
            (Some(system), Some(event)) => Identity::Known {
                feed: (system == "event-id").then_some(row.station.feed),
                system,
                event,
                title: folded_title.to_owned(),
                start: row.start,
            },
            _ => Identity::Airing(row.id),
        };
        for channel in &window.channels[&row.station] {
            if selected
                .is_some_and(|pairs| !pairs.selected.contains(&(row.id, channel.id.as_str())))
            {
                continue;
            }
            if restrict.is_some_and(|(id, _)| channel.id != id) {
                continue;
            }
            for origin in &channel.programme_origins {
                if restrict.is_some_and(|(_, slot)| origin.slot != slot)
                    || !channel.has_live_line(origin.slot)
                {
                    continue;
                }
                let matched = airing.match_station_ref(
                    origin.slot,
                    &origin.anchor,
                    title,
                    origin.folded_name(),
                    origin.station_group,
                    selected.is_some(),
                );
                if matched.is_none()
                    && selected.is_some_and(|pairs| {
                        !pairs.unlabelled.contains(&(row.id, channel.id.as_str()))
                    })
                {
                    continue;
                }
                let target_key = matched.map_or("", |(target, _)| target.id.as_str());
                if restrict.is_none()
                    && !editorial.visible(target_key, &channel.id, row.start, row.stop)
                {
                    continue;
                }
                let recognized = matched
                    .map(|(target, manual)| recognitions.for_airing(target, manual, &row.title));
                let merged_identity = if selected.is_some()
                    && recognized.as_ref().is_some_and(|r| !r.target.is_event)
                    && !matches!(&identity, Identity::Known { feed: None, .. })
                    && let Some(stop) = row.stop
                    && let Some(episode) =
                        episode_identity(folded_title, airing.evidence.subtitle(), row.start, stop)
                {
                    episode
                } else if matches!(identity, Identity::Airing(_)) {
                    if recognized
                        .as_ref()
                        .is_some_and(|r| r.target.is_event && r.target.hide_description)
                    {
                        let folded_sub = airing.evidence.subtitle();
                        let has_matchup = |s: &str| {
                            s.contains(" vs ")
                                || s.contains(" vs. ")
                                || s.contains(" v ")
                                || s.contains(" @ ")
                                || s.contains(" - ")
                                || s.contains("对阵")
                        };
                        let sub_matchup = has_matchup(folded_sub);
                        if has_matchup(folded_title) || sub_matchup {
                            let sub_key = if sub_matchup {
                                folded_title_key(folded_sub)
                            } else {
                                String::new()
                            };
                            Identity::RuleEvent {
                                bucket: row.start.div_euclid(300),
                                key: if sub_key.is_empty() {
                                    title.to_owned()
                                } else {
                                    sub_key
                                },
                            }
                        } else {
                            identity.clone()
                        }
                    } else {
                        identity.clone()
                    }
                } else {
                    identity.clone()
                };
                let index = *indices
                    .entry((merged_identity, target_key))
                    .or_insert_with(|| {
                        let index = programmes.len();
                        let omit_description = recognized
                            .as_ref()
                            .is_some_and(|value| value.target.hide_description);
                        programmes.push(Programme {
                            live: false,
                            id: format!("{}:{index}", row.id),
                            title: row.title.clone(),
                            subtitle: row.subtitle.clone(),
                            search_tags: Arc::from(row.search_tags.as_str()),
                            description: shared_description(
                                &mut descriptions,
                                programmes.last(),
                                if omit_description {
                                    ""
                                } else {
                                    &row.description
                                },
                            ),
                            start: row.start,
                            stop: row.stop,
                            channels: Vec::with_capacity(1),
                            recognition: recognized.clone(),
                        });
                        index
                    });
                let programme = &mut programmes[index];
                if recognized.as_ref().is_some_and(|value| value.manual) {
                    programme.recognition = recognized.clone();
                }
                programme.stop = programme.stop.max(row.stop);
                if seen.insert((index, channel.id.as_str(), row.start, row.stop)) {
                    let live = live_at(row.start, row.stop, reference);
                    programme.live |= live;
                    let route = routes
                        .entry((channel.id.as_str(), origin.slot, origin.anchor.as_str()))
                        .or_insert_with(|| {
                            Arc::new(Route {
                                id: channel.id.clone(),
                                name: channel.name.clone(),
                                source_slot: origin.slot,
                                source_name: origin.line.source_name.to_string(),
                                directory_position: channel.directory_position,
                                anchor: origin.anchor.clone(),
                                region: channel.region.clone(),
                            })
                        });
                    programme.channels.push(Choice {
                        live,
                        start: row.start,
                        stop: row.stop,
                        route: Arc::clone(route),
                        title_key: Arc::clone(title_key.get_or_insert_with(|| Arc::from(title))),
                        recognition: recognized,
                    });
                }
            }
        }
    }
    (programmes, window.refill_at.is_some())
}
