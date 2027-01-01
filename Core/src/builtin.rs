use crate::fingerprint::digest;

pub(crate) const PRIMARY: i64 = i64::MAX - 1;
pub(crate) const SUPPLEMENTAL: i64 = i64::MAX;
pub(crate) const SUPPLEMENTAL_ID: &str = "builtin.channels.2";

const INDEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/matches.bin"));
pub(crate) const PACK: &str = "builtin.programmes";

fn lookup(domain: u8, folded: &str) -> Option<u128> {
    let key = digest(domain, folded);
    let (rows, _) = INDEX.as_chunks::<48>();
    let index = rows.binary_search_by(|r| r[..32].cmp(&key)).ok()?;
    Some(u128::from_be_bytes(rows[index][32..].try_into().unwrap()))
}

use crate::{
    programme_resources::{Artwork, Descriptions, Resources},
    programme_rules, rules,
};
use std::{collections::HashMap, sync::LazyLock};

#[derive(serde::Deserialize)]
struct ChannelInfo {
    position: u32,
    supplemental: bool,
    region: String,
    provider: Option<String>,
    group: String,
}

#[derive(serde::Deserialize)]
struct ProgrammeInfo {
    category: String,
    descriptions: Descriptions,
    poster: Option<String>,
    #[serde(default)]
    event: bool,
    #[serde(default)]
    language: Option<String>,
}

type CompiledTitle = ((String, usize, usize, [u8; 32]), String);

#[derive(Default)]
pub(crate) struct ScheduleRules<T> {
    exact: HashMap<[u8; 32], T>,
    prefixes: std::collections::BTreeMap<usize, HashMap<[u8; 32], T>>,
    contains: std::collections::BTreeMap<usize, HashMap<[u8; 32], T>>,
}

fn read_metadata<T: serde::de::DeserializeOwned>(input: &[u8]) -> T {
    serde_json::from_reader(flate2::read::ZlibDecoder::new(input)).expect("embedded metadata")
}

// A channel lookup only loads channel metadata. Programme cards and scoped
// rules are independent, so opening a channel library cannot initialize either.
static CHANNEL_LABELS: LazyLock<HashMap<u128, (i64, rules::Target)>> = LazyLock::new(|| {
    let channels: HashMap<String, ChannelInfo> = read_metadata(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/channel-labels.bin"
    )));
    channels
        .into_iter()
        .map(|(key, row)| {
            let target = rules::Target {
                key: format!("builtin.{key}"),
                name: String::new(),
                localized: Default::default(),
                region: Some(row.region),
                provider: row.provider,
                directory_position: Some(row.position),
                group: row.group,
                adult: false,
                non_regular: false,
            };
            let priority = if row.supplemental {
                SUPPLEMENTAL
            } else {
                PRIMARY
            };
            (
                u128::from_str_radix(&key, 16).expect("channel key"),
                (priority, target),
            )
        })
        .collect()
});

static PROGRAMME_LABELS: LazyLock<HashMap<u128, programme_rules::Target>> = LazyLock::new(|| {
    let programmes: HashMap<String, ProgrammeInfo> = read_metadata(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/programme-labels.bin"
    )));
    programmes
        .into_iter()
        .map(|(key, row)| {
            let target = programme_rules::Target {
                id: format!("programme:{PACK}/{key}"),
                name: String::new(),
                category: row.category.into(),
                language: row.language,
                resources: Resources {
                    descriptions: row.descriptions,
                    category: row.poster.map(|full| {
                        Artwork {
                            preview: full.clone(),
                            full,
                        }
                        .into()
                    }),
                    ..Default::default()
                }
                .into(),
                hide_description: false,
                is_event: row.event,
                discovery: None,
            };
            (
                u128::from_str_radix(&key, 16).expect("programme key"),
                target,
            )
        })
        .collect()
});

static PROGRAMME_SCOPE: LazyLock<HashMap<u128, ScheduleRules<u128>>> = LazyLock::new(|| {
    let compiled: Vec<CompiledTitle> = read_metadata(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/programme-scope.bin"
    )));
    let mut scoped = HashMap::<u128, ScheduleRules<u128>>::new();
    for ((station, mode, len, word), id) in compiled {
        let rules = scoped
            .entry(u128::from_str_radix(&station, 16).unwrap())
            .or_default();
        let terms = match mode {
            0 => &mut rules.exact,
            1 => rules.prefixes.entry(len).or_default(),
            2 => rules.contains.entry(len).or_default(),
            _ => unreachable!(),
        };
        terms.insert(word, u128::from_str_radix(&id, 16).unwrap());
    }
    scoped
});

pub(crate) fn channel(station: u128) -> Option<((i64, usize), &'static rules::Target)> {
    let (priority, target) = CHANNEL_LABELS.get(&station)?;
    Some(((*priority, 0), target))
}

#[cfg(test)]
pub(crate) fn channel_from_folded(folded: &str) -> Option<((i64, usize), &'static rules::Target)> {
    channel(station_group(folded))
}

pub(crate) fn programme(folded: &str) -> Option<&'static programme_rules::Target> {
    PROGRAMME_LABELS.get(&lookup(b'P', folded)?)
}

pub(crate) fn programmes() -> impl Iterator<Item = &'static programme_rules::Target> {
    PROGRAMME_LABELS.values()
}

pub(crate) fn is_programme(id: &str) -> bool {
    id.starts_with("programme:builtin.programmes/")
}

pub(crate) fn station_group(folded: &str) -> u128 {
    crate::fingerprint::station_group(folded, |label| lookup(b'C', label))
}

pub(crate) fn curated(station: u128, title: &str) -> Option<&'static programme_rules::Target> {
    let id = PROGRAMME_SCOPE.get(&station)?.resolve(title, |id| {
        PROGRAMME_LABELS
            .get(&id)
            .is_some_and(|target| target.is_event)
    })?;
    PROGRAMME_LABELS.get(&id)
}

impl<T: Copy> ScheduleRules<T> {
    pub(crate) fn insert(&mut self, mode: usize, title: &str, target: T) -> Option<T> {
        let terms = match mode {
            0 => &mut self.exact,
            1 => self.prefixes.entry(title.len()).or_default(),
            2 => self.contains.entry(title.len()).or_default(),
            _ => unreachable!(),
        };
        terms.insert(digest(b'T', title), target)
    }

    pub(crate) fn resolve(&self, title: &str, is_event: impl Fn(T) -> bool) -> Option<T> {
        let resolve = |value: &str| {
            if let Some(id) = self.exact.get(&digest(b'T', value)) {
                return Some(*id);
            }
            for (&len, terms) in self.prefixes.range(..=value.len()).rev() {
                if let Some(prefix) = value.get(..len)
                    && programme_rules::Matcher::ascii_word_boundary(value, 0, len)
                    && let Some(id) = terms.get(&digest(b'T', prefix))
                {
                    return Some(*id);
                }
            }
            None
        };
        let id = resolve(title)
            .or_else(|| {
                // Common XMLTV presentation wrappers are not part of the programme brand.
                let clean = title
                    .strip_prefix('《')
                    .and_then(|s| s.strip_suffix('》'))
                    .or_else(|| {
                        ["直播:", "现场直播:", "重播:", "首播:"]
                            .iter()
                            .find_map(|p| title.strip_prefix(p))
                    });
                clean.and_then(|s| resolve(s.trim()))
            })
            .or_else(|| {
                let id = resolve(event_body(title)?)?;
                is_event(id).then_some(id)
            })
            .or_else(|| {
                for (&len, terms) in self.contains.range(..=title.len()).rev() {
                    for (start, _) in title.char_indices() {
                        if let Some(part) = title.get(start..start + len)
                            && programme_rules::Matcher::ascii_word_boundary(
                                title,
                                start,
                                start + len,
                            )
                            && let Some(id) = terms.get(&digest(b'T', part))
                        {
                            return Some(*id);
                        }
                    }
                }
                None
            })?;
        if is_event(id)
            && [
                "集锦",
                "精华",
                "前瞻",
                "盘点",
                "周刊",
                "highlights",
                "preview",
                "magazine",
            ]
            .iter()
            .any(|word| title.contains(word))
        {
            return None;
        }
        Some(id)
    }
}

pub(crate) fn has_collection(station: u128) -> bool {
    PROGRAMME_SCOPE.contains_key(&station)
}

// Strip only known schedule wrappers. A year or a platform alone is never
// evidence of a fixture. The remainder must resolve to a station-scoped event.
fn event_body(title: &str) -> Option<&str> {
    let mut s = title;
    for _ in 0..2 {
        let Some(rest) = [
            "现场直播",
            "实况录像",
            "国际足球赛场",
            "足球世界",
            "直播",
            "重播",
        ]
        .iter()
        .find_map(|word| s.strip_prefix(word)) else {
            break;
        };
        s = rest.trim_start_matches([' ', '-', ':', '—']);
    }
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if matches!(digits, 2 | 4) {
        let rest = &s[digits..];
        if let Some(part) = rest.strip_prefix(['/', '-']) {
            let n = part.bytes().take_while(u8::is_ascii_digit).count();
            if matches!(n, 2 | 4) {
                s = &part[n..];
            }
        } else if digits == 4 && rest.starts_with('年') {
            s = &rest['年'.len_utf8()..];
        }
        s = s.trim_start();
        s = s
            .strip_prefix("赛季")
            .unwrap_or(s)
            .trim_start_matches([' ', '-', ':']);
    }
    (s != title && !s.is_empty()).then_some(s)
}
