// Indices address the visible channels (or raw_channels) of this same snapshot only.
// Sort the navigation indices only. Raw sources retain their own order and identity.
use crate::{
    builtin,
    catalog::{Channel, RawChannel},
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

#[derive(Deserialize)]
struct DirectoryData {
    favorites_region: String,
    ordinary_rule_pack: String,
    supplemental_rule_pack: String,
    unspecified_region: String,
    uncategorized: String,
    mainland: String,
    mainland_local: String,
    local_suffix: String,
    other_local: String,
    international: String,
    carousel: String,
    other_channels: String,
    sports_events: String,
    live_match: String,
    event_replay: String,
    live: String,
    uhd: String,
    topic_prefix: String,
    cctv: String,
    satellite: String,
    provincial: String,
    cetv: String,
    mainland_keep: Vec<String>,
    markets: Vec<String>,
    streams: Vec<String>,
    topics: Vec<String>,
    local: Vec<String>,
    events: Vec<String>,
    networks: HashMap<String, Vec<String>>,
}

static DATA: LazyLock<DirectoryData> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../data/channel_directory.json"))
        .expect("embedded channel_directory data")
});

pub(crate) fn favorites_region() -> &'static str {
    DATA.favorites_region.as_str()
}

pub(crate) fn ordinary_rule_pack() -> &'static str {
    DATA.ordinary_rule_pack.as_str()
}

pub(crate) fn supplemental_rule_pack() -> &'static str {
    DATA.supplemental_rule_pack.as_str()
}

pub(crate) fn unspecified_region() -> &'static str {
    DATA.unspecified_region.as_str()
}

pub(crate) fn uncategorized() -> &'static str {
    DATA.uncategorized.as_str()
}

pub(crate) fn mainland_region() -> &'static str {
    DATA.mainland.as_str()
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct NavChannelMove {
    pub region: String,
    pub provider: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct NavLayoutOverrides {
    #[serde(default)]
    pub channel_moves: HashMap<String, NavChannelMove>,
    #[serde(default)]
    pub channel_orders: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub provider_moves: HashMap<String, String>,
    #[serde(default)]
    pub provider_orders: HashMap<String, Vec<String>>,
}

impl NavLayoutOverrides {
    pub(crate) fn mode_key(mode_raw: &str) -> &'static str {
        match mode_raw {
            "STREAM" => "STREAM",
            _ => "TV",
        }
    }

    pub(crate) fn channel_order_key(mode: &str, region: &str, provider: &str) -> String {
        format!("{mode}|{region}|{provider}")
    }

    pub(crate) fn provider_move_key(mode: &str, source_region: &str, provider: &str) -> String {
        format!("{mode}|{source_region}|{provider}")
    }

    pub(crate) fn provider_order_key(mode: &str, region: &str) -> String {
        format!("{mode}|{region}")
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize)]
#[serde(rename_all = "UPPERCASE")]
enum Mode {
    Tv,
    Stream,
    Raw,
}

impl Mode {
    fn as_str(self) -> &'static str {
        match self {
            Mode::Tv => "TV",
            Mode::Stream => "STREAM",
            Mode::Raw => "RAW",
        }
    }
}

#[derive(Serialize)]
pub(super) struct Region<'a> {
    mode: Mode,
    name: Cow<'a, str>,
    slot: Option<u32>,
    #[serde(skip)]
    restricted: bool,
    providers: Vec<Provider<'a>>,
}

#[derive(Serialize)]
struct Provider<'a> {
    name: Cow<'a, str>,
    indices: Vec<usize>,
}

// Keep the middle column short enough for the compact menu. The original
// rule group stays available to guide matching and coverage reports.
pub(super) fn mainland_provider(channel: &mut Channel) {
    let d = &*DATA;
    let name = channel.provider.as_str();
    if d.mainland_keep.iter().any(|k| k == name) || name.ends_with(d.local_suffix.as_str()) {
        return;
    }
    if name == d.satellite {
        channel.provider = d.provincial.clone();
    } else if d.topics.iter().any(|t| t == &channel.group) {
        channel.provider = format!("{}{}", d.topic_prefix, channel.group);
    }
}

// Only the channel menu splits off local stations. Keep the original country
// for programme discovery and the original group for rule statistics.
pub(super) fn location(channel: &Channel) -> (Option<&str>, &str) {
    let d = &*DATA;
    let region = channel.region.as_deref();
    if region == Some(d.mainland.as_str())
        && matches!(
            channel.rule_priority,
            Some(builtin::PRIMARY | builtin::SUPPLEMENTAL)
        )
        && let Some(area) = channel.provider.strip_suffix(d.local_suffix.as_str())
    {
        return (
            Some(d.mainland_local.as_str()),
            if area.is_empty() {
                d.other_local.as_str()
            } else {
                area
            },
        );
    }
    (region, &channel.provider)
}

fn position<S: AsRef<str>>(list: &[S], name: &str) -> usize {
    list.iter()
        .position(|entry| entry.as_ref() == name)
        .unwrap_or(list.len())
}

fn region_order(mode: Mode, name: &str) -> usize {
    let d = &*DATA;
    match mode {
        Mode::Raw => 0,
        _ if name.is_empty() => usize::MAX,
        Mode::Tv if name == d.international => d.markets.len() + 1,
        Mode::Tv => position(&d.markets, name),
        Mode::Stream if name == d.carousel => d.streams.len() + 1,
        Mode::Stream => position(&d.streams, name),
    }
}

fn provider_order(mode: Mode, region: &str, name: &str) -> (u8, usize) {
    let d = &*DATA;
    if name.is_empty() {
        return (10, 0);
    }
    if name == d.other_channels {
        return (9, 0);
    }
    if mode == Mode::Stream {
        if region == d.sports_events {
            if name == d.live_match {
                return (1, 0);
            }
            if name == d.event_replay {
                return (2, 0);
            }
            return (0, position(&d.events, name));
        }
        if name == d.live {
            return (0, 0);
        }
        if name == d.uhd {
            return (0, 1);
        }
        if d.markets.iter().any(|m| m == name) {
            return (1, position(&d.markets, name));
        }
        return (2, position(&d.topics, name));
    }
    if region == d.mainland_local {
        return (0, position(&d.local, name));
    }
    if region == d.mainland {
        if let Some(topic) = name.strip_prefix(d.topic_prefix.as_str()) {
            return (1, position(&d.topics, topic));
        }
        if name == d.cctv {
            return (0, 0);
        }
        if name == d.provincial {
            return (0, 1);
        }
        if name == "CGTN" {
            return (2, 0);
        }
        if name == d.cetv {
            return (2, 1);
        }
        return (3, 0);
    }
    if let Some(main) = d.networks.get(region)
        && let Some(index) = main.iter().position(|entry| entry == name)
    {
        return (0, index);
    }
    if let Some(index) = d.topics.iter().position(|topic| topic == name) {
        return (1, index);
    }
    (
        2,
        position(
            &[
                "ESPN",
                "Sky Sports",
                "TNT Sports",
                "beIN Sports",
                "Eurosport",
                "FOX Sports",
                "NBC Sports",
                "TSN",
                "Sportsnet",
                "SPOTV",
                "StarHub",
                "Blue Sport",
                "Premier Sports",
            ],
            name,
        ),
    )
}

pub(super) fn project<'a>(channels: &'a [Channel], raw: &'a [RawChannel]) -> Vec<Region<'a>> {
    project_with_layout(
        channels,
        raw,
        &NavLayoutOverrides::default(),
        &HashMap::new(),
    )
}

pub(super) fn project_with_layout<'a>(
    channels: &'a [Channel],
    raw: &'a [RawChannel],
    overrides: &NavLayoutOverrides,
    hidden_by_pack: &HashMap<String, HashSet<String>>,
) -> Vec<Region<'a>> {
    let mut regions = Vec::<Region<'a>>::new();
    let mut region_index: HashMap<(Mode, Option<u32>, String), usize> = HashMap::new();
    let mut provider_index: HashMap<(usize, String), usize> = HashMap::new();

    for (i, row) in channels
        .iter()
        .map(Channel::view)
        .enumerate()
        .chain(raw.iter().map(RawChannel::view).enumerate())
    {
        let mode = match (row.source_slot, row.non_regular) {
            (Some(_), _) => Mode::Raw,
            (_, true) => Mode::Stream,
            _ => Mode::Tv,
        };
        let mut reg_name: Cow<'a, str> = Cow::Borrowed(row.region.unwrap_or_default());
        let mut prov_name: Cow<'a, str> = Cow::Borrowed(row.provider);

        if mode != Mode::Raw {
            let channel = &channels[i];
            if !hidden_by_pack.is_empty() {
                let pack_key: Option<&str> = match channel.rule_priority {
                    Some(builtin::PRIMARY) => Some(""),
                    Some(builtin::SUPPLEMENTAL) => Some(builtin::SUPPLEMENTAL_ID),
                    _ => None,
                };
                let rule_key = channel.id.strip_prefix("rule:").unwrap_or(&channel.id);
                let is_hidden = if let Some(pk) = pack_key {
                    hidden_by_pack.get(pk).is_some_and(|set| {
                        set.contains(rule_key)
                            || set.contains(&channel.id)
                            || channel.anchors.iter().any(|a| set.contains(a))
                    })
                } else {
                    hidden_by_pack.values().any(|set| {
                        set.contains(rule_key)
                            || set.contains(&channel.id)
                            || channel.anchors.iter().any(|a| set.contains(a))
                    })
                };
                if is_hidden {
                    continue;
                }
            }
            if let Some(moved) = channel
                .anchors
                .iter()
                .find_map(|a| overrides.channel_moves.get(a))
                .or_else(|| overrides.channel_moves.get(&channel.id))
            {
                reg_name = Cow::Owned(moved.region.clone());
                prov_name = Cow::Owned(moved.provider.clone());
            } else {
                let pkey = NavLayoutOverrides::provider_move_key(
                    mode.as_str(),
                    reg_name.as_ref(),
                    prov_name.as_ref(),
                );
                if let Some(target_region) = overrides.provider_moves.get(&pkey) {
                    reg_name = Cow::Owned(target_region.clone());
                }
            }
        }

        let key = (
            mode,
            row.source_slot,
            if mode == Mode::Raw {
                String::new()
            } else {
                reg_name.as_ref().to_owned()
            },
        );
        let r = *region_index.entry(key).or_insert_with(|| {
            regions.push(Region {
                mode,
                name: reg_name.clone(),
                slot: row.source_slot,
                restricted: mode != Mode::Raw && channels[i].restricted_region,
                providers: vec![],
            });
            regions.len() - 1
        });
        let providers = &mut regions[r].providers;
        let p = *provider_index
            .entry((r, prov_name.as_ref().to_owned()))
            .or_insert_with(|| {
                providers.push(Provider {
                    name: prov_name.clone(),
                    indices: vec![],
                });
                providers.len() - 1
            });
        providers[p].indices.push(i);
    }

    // Stable ties preserve unknown groups, live event listings and source order.
    regions.sort_by_key(|r| (r.mode, r.restricted, region_order(r.mode, r.name.as_ref())));
    for region in regions.iter_mut().filter(|r| r.mode != Mode::Raw) {
        let porder_key =
            NavLayoutOverrides::provider_order_key(region.mode.as_str(), region.name.as_ref());
        let custom_porder = overrides.provider_orders.get(&porder_key);
        region.providers.sort_by_cached_key(|p| {
            let custom_rank = custom_porder
                .and_then(|list| list.iter().position(|name| name == p.name.as_ref()))
                .unwrap_or(usize::MAX);
            (
                custom_rank,
                provider_order(region.mode, region.name.as_ref(), p.name.as_ref()),
            )
        });
        for provider in &mut region.providers {
            let corder_key = NavLayoutOverrides::channel_order_key(
                region.mode.as_str(),
                region.name.as_ref(),
                provider.name.as_ref(),
            );
            let custom_corder = overrides.channel_orders.get(&corder_key);
            if let Some(list) = custom_corder {
                let rank_map: HashMap<&str, usize> = list
                    .iter()
                    .enumerate()
                    .map(|(idx, key)| (key.as_str(), idx))
                    .collect();
                provider.indices.sort_by_cached_key(|&i| {
                    let ch = &channels[i];
                    let custom_rank = rank_map
                        .get(ch.id.as_str())
                        .copied()
                        .or_else(|| {
                            ch.anchors
                                .iter()
                                .filter_map(|a| rank_map.get(a.as_str()).copied())
                                .min()
                        })
                        .unwrap_or(usize::MAX);
                    (custom_rank, ch.directory_position)
                });
            } else if region.mode == Mode::Tv {
                provider
                    .indices
                    .sort_by_key(|&i| channels[i].directory_position);
            }
        }
    }

    regions
}
